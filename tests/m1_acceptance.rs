//! Independent acceptance and regression tests for docs/SPECIFICATION.md v1.
mod support;

use serde_json::{json, Value};
use support::*;
use verent::{Diagnostic, Edge, EdgeKind, Expr, Op, Primitive, Program, Snapshot, Stmt};

fn accept(program: Program) -> Snapshot {
    Snapshot::accept(program).unwrap_or_else(|diagnostic| {
        panic!(
            "valid fixture rejected: {}",
            serde_json::to_string(&diagnostic).unwrap()
        )
    })
}

fn decode(bytes: &[u8]) -> Snapshot {
    Snapshot::from_json(bytes).unwrap_or_else(|diagnostic| {
        panic!(
            "valid JSON rejected: {}",
            serde_json::to_string(&diagnostic).unwrap()
        )
    })
}

fn diagnostic(result: Result<Snapshot, Diagnostic>) -> Value {
    let err = match result {
        Ok(_) => panic!("invalid candidate accepted"),
        Err(err) => err,
    };
    let value = serde_json::to_value(err).unwrap();
    let record = value
        .as_object()
        .expect("machine-readable diagnostic object");
    for field in ["code", "path", "message"] {
        assert!(
            record
                .get(field)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty()),
            "diagnostic requires nonempty {field}: {value}"
        );
    }
    if let Some(entity) = record.get("entity") {
        assert!(
            entity.is_string() || entity.is_null(),
            "invalid entity: {value}"
        );
    }
    value
}

fn rejects(program: Program) {
    let bytes = serde_json::to_vec(&program).unwrap();
    let first = diagnostic(Snapshot::accept(program.clone()));
    let repeated = diagnostic(Snapshot::accept(program));
    assert_eq!(first["code"], repeated["code"], "stable diagnostic code");
    assert_eq!(first["path"], repeated["path"], "stable diagnostic path");
    diagnostic(Snapshot::from_json(&bytes));
}

fn accepts_in_both_paths(program: Program) -> Snapshot {
    let bytes = serde_json::to_vec(&program).unwrap();
    let snapshot = accept(program);
    let imported = decode(&bytes);
    assert_eq!(snapshot.canonical_json(), imported.canonical_json());
    assert_eq!(snapshot.hash(), imported.hash());
    snapshot
}

// Frozen named M0 fixtures (§5), exercised through both constructors and decoding.
macro_rules! positive_fixture {
    ($name:ident) => {
        #[test]
        fn $name() {
            accepts_in_both_paths(support::$name());
        }
    };
}
macro_rules! negative_fixture {
    ($name:ident) => {
        #[test]
        fn $name() {
            rejects(support::$name());
        }
    };
}

positive_fixture!(empty);
positive_fixture!(add);
positive_fixture!(scalar_aliases);
positive_fixture!(locals);
positive_fixture!(qualified_calls);
positive_fixture!(distinct_module_names);
negative_fixture!(duplicate_id);
negative_fixture!(duplicate_name);
negative_fixture!(dangling_type);
negative_fixture!(wrong_kind);
negative_fixture!(out_of_scope_read);
negative_fixture!(mismatched_return);
negative_fixture!(bad_arity);
negative_fixture!(recursion);
negative_fixture!(malformed_body);

#[test]
fn canonical_add_example_and_independent_sha256_oracle() {
    let snapshot = accept(support::add());
    // Literal canonical bytes prescribed by §§2,4. Hashes calculated separately
    // using Python hashlib over the specified domain, NUL and those bytes.
    let expected = br#"{"schema":1,"modules":[{"schema":1,"id":"m","name":"arithmetic","imports":[]}],"types":[],"functions":[{"schema":1,"id":"f_add","module":"m","name":"add","params":[{"id":"a","name":"a","ty":{"primitive":"u32"}},{"id":"b","name":"b","ty":{"primitive":"u32"}}],"result":{"primitive":"u32"},"body":[{"return":{"binary":{"op":"add","left":{"read":"a"},"right":{"read":"b"}}}}]}]}"#;
    assert_eq!(snapshot.canonical_json(), expected);
    assert_eq!(
        snapshot.hash(),
        "1138bdf562f80c7900448f14c3b94bb327363d72fed3713a17903ed0ba04baba"
    );
    assert_eq!(
        snapshot.revision("m"),
        Some("6ad566c9c4d03f8d57a2a9d961f456025aa9562a3e2e6fb66eb6fd52b1df26aa")
    );
    assert_eq!(
        snapshot.revision("f_add"),
        Some("a09cc88ab2b00341a07722dc76c0fe5b40136d2937c0313bf30e7dbef1d70bc5")
    );
    let aliases = accept(support::scalar_aliases());
    assert_eq!(
        aliases.revision("t"),
        Some("378b970650ee889f70ea235db11951dc54a41e50e547529a52598d8bcfa72476")
    );
    assert_eq!(snapshot.resolve("arithmetic", "add"), Some("f_add"));
    assert_eq!(snapshot.resolve("arithmetic", "absent"), None);
    assert_eq!(snapshot.revision("absent"), None);
    let restored = decode(expected);
    assert_eq!(restored.canonical_json(), expected);
    assert_eq!(restored.hash(), snapshot.hash());
    assert_eq!(restored.revision("f_add"), snapshot.revision("f_add"));
    assert_eq!(restored.resolve("arithmetic", "add"), Some("f_add"));

    let mut edited = restored.program().clone();
    edited.functions[0].name = "sum".into();
    let renamed = accept(edited);
    assert_eq!(renamed.resolve("arithmetic", "sum"), Some("f_add"));
    assert_eq!(renamed.resolve("arithmetic", "add"), None);
    assert_ne!(renamed.hash(), restored.hash());
    assert_ne!(renamed.revision("f_add"), restored.revision("f_add"));
    assert_eq!(renamed.revision("m"), restored.revision("m"));
    assert_eq!(restored.resolve("arithmetic", "add"), Some("f_add"));
    assert_eq!(restored.canonical_json(), expected);
    assert_eq!(snapshot.canonical_json(), expected);

    let mut reverted = renamed.program().clone();
    reverted.functions[0].name = "add".into();
    assert_eq!(accept(reverted).hash(), restored.hash());
}

fn edge_key(edge: Edge) -> (String, String, &'static str) {
    let kind = match edge.kind {
        EdgeKind::Membership => "membership",
        EdgeKind::Import => "import",
        EdgeKind::TypeUse => "type_use",
        EdgeKind::Call => "call",
        EdgeKind::Read => "read",
    };
    (edge.source, edge.target, kind)
}

type EdgeTriple<'a> = (&'a str, &'a str, &'a str);

fn assert_edges(actual: Vec<Edge>, expected: &[EdgeTriple<'_>]) {
    let mut actual: Vec<_> = actual.into_iter().map(edge_key).collect();
    actual.sort();
    let mut expected: Vec<_> = expected
        .iter()
        .map(|(s, t, k)| (s.to_string(), t.to_string(), *k))
        .collect();
    expected.sort();
    assert_eq!(actual, expected);
}

#[test]
fn exact_forward_and_reverse_edges_and_rename_isolation() {
    let snapshot = accept(support::qualified_calls());
    let expected = [
        ("t", "m", "membership"),
        ("t_other", "m", "membership"),
        ("f_add", "m", "membership"),
        ("f_call", "z", "membership"),
        ("z", "aux", "import"),
        ("z", "m", "import"),
        ("f_add", "t", "type_use"),
        ("f_add", "t_other", "type_use"),
        ("f_call", "t_other", "type_use"),
        ("f_call", "f_add", "call"),
        ("f_add", "a", "read"),
        ("f_add", "first", "read"),
        ("f_add", "second", "read"),
    ];
    // The named type t occurs in a parameter and local; second is read twice.
    // Filtering the independent expected relation exercises every entity, plus unused b.
    let ids = [
        "m", "z", "aux", "t", "t_other", "f_add", "f_call", "a", "b", "first", "second",
    ];
    let check = |snapshot: &Snapshot| {
        for id in ids {
            let forward: Vec<_> = expected
                .iter()
                .copied()
                .filter(|(s, _, _)| *s == id)
                .collect();
            let reverse: Vec<_> = expected
                .iter()
                .copied()
                .filter(|(_, t, _)| *t == id)
                .collect();
            assert_edges(snapshot.dependencies(id), &forward);
            assert_edges(snapshot.dependents(id), &reverse);
        }
    };
    check(&snapshot);
    let restored = decode(&snapshot.canonical_json());
    check(&restored);
    let mut renamed = snapshot.program().clone();
    renamed
        .functions
        .iter_mut()
        .find(|f| f.id == "f_add")
        .unwrap()
        .name = "sum".into();
    let renamed = accept(renamed);
    check(&renamed);
    assert_eq!(renamed.resolve("arithmetic", "sum"), Some("f_add"));
    assert_eq!(snapshot.resolve("arithmetic", "add"), Some("f_add"));
    assert_eq!(snapshot.revision("f_call"), renamed.revision("f_call"));
    assert_ne!(snapshot.revision("f_add"), renamed.revision("f_add"));
    assert_ne!(snapshot.hash(), renamed.hash());
    let original = snapshot.canonical_json();
    let mut invalid = renamed.program().clone();
    invalid.functions.retain(|f| f.id != "f_add");
    rejects(invalid);
    assert_eq!(snapshot.canonical_json(), original);
    check(&snapshot);
    check(&renamed);
}

#[test]
fn same_names_resolve_by_module_and_are_case_sensitive() {
    let mut program = support::distinct_module_names();
    program.functions.push(function(
        "f_upper",
        "m",
        "Add",
        vec![],
        primitive(Primitive::Unit),
        vec![Stmt::Return(Expr::Unit)],
    ));
    let snapshot = accept(program);
    assert_eq!(snapshot.resolve("arithmetic", "add"), Some("f_add"));
    assert_eq!(snapshot.resolve("client", "add"), Some("f_call"));
    assert_eq!(snapshot.resolve("arithmetic", "Add"), Some("f_upper"));
    assert_eq!(snapshot.resolve("auxiliary", "Count"), Some("t_aux"));
    assert_eq!(snapshot.resolve("arithmetic", "Count"), Some("t"));
    assert_eq!(snapshot.resolve("client", "Count"), None);
    assert_eq!(snapshot.resolve("client", "sum"), None);
    assert_eq!(snapshot.resolve("Arithmetic", "add"), None);
}

#[test]
fn canonical_json_ignores_field_order_whitespace_and_equivalent_escapes() {
    // Keys deliberately reversed and an ASCII equivalent escape in a name.
    let input = br#"
    {"functions":[],"types":[],"modules":[
        {"imports":[],"name":"\u0061rithmetic","id":"m","schema":1}
    ],"schema":1}
    "#;
    let expected = br#"{"schema":1,"modules":[{"schema":1,"id":"m","name":"arithmetic","imports":[]}],"types":[],"functions":[]}"#;
    let decoded = decode(input);
    assert_eq!(decoded.canonical_json(), expected);
    assert_eq!(decoded.hash(), decode(expected).hash());
}

#[test]
fn all_canonical_permutations_have_identical_bytes_and_revisions() {
    let mut fixture = support::distinct_module_names();
    // Four modules, three types, three functions, three imports. Exhaustively
    // permute all collections separately and in combination.
    fixture.modules.push(module("extra", "extra", &[]));
    fixture
        .modules
        .iter_mut()
        .find(|m| m.id == "z")
        .unwrap()
        .imports
        .push("extra".into());
    fixture.functions.push(function(
        "f_aux",
        "aux",
        "ok",
        vec![],
        primitive(Primitive::Bool),
        vec![Stmt::Return(Expr::Bool(true))],
    ));
    let initial = accept(fixture.clone());
    let canonical = initial.canonical_json();
    let expected_ids = |field: &str| -> Vec<String> {
        serde_json::from_slice::<Value>(&canonical).unwrap()[field]
            .as_array()
            .unwrap()
            .iter()
            .map(|entity| entity["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(expected_ids("modules"), ["aux", "extra", "m", "z"]);
    assert_eq!(expected_ids("types"), ["t", "t_aux", "t_other"]);
    assert_eq!(expected_ids("functions"), ["f_add", "f_aux", "f_call"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&canonical).unwrap()["modules"][3]["imports"],
        json!(["aux", "extra", "m"])
    );
    fn permute<T: Clone>(source: &[T]) -> Vec<Vec<T>> {
        if source.is_empty() {
            return vec![vec![]];
        }
        let mut permutations = Vec::new();
        for i in 0..source.len() {
            let mut remainder = source.to_vec();
            let first = remainder.remove(i);
            for tail in permute(&remainder) {
                let mut permutation = vec![first.clone()];
                permutation.extend(tail);
                permutations.push(permutation);
            }
        }
        permutations
    }
    // 24 * 6 * 6 * 6 = 5184 orderings. No random seed required.
    for modules in permute(&fixture.modules) {
        for types in permute(&fixture.types) {
            for functions in permute(&fixture.functions) {
                let position = modules.iter().position(|m| m.id == "z").unwrap();
                for imports in permute(&modules[position].imports) {
                    let mut candidate = fixture.clone();
                    candidate.modules = modules.clone();
                    candidate.modules[position].imports = imports;
                    candidate.types = types.clone();
                    candidate.functions = functions.clone();
                    let other = accept(candidate);
                    assert_eq!(other.canonical_json(), canonical);
                    assert_eq!(other.hash(), initial.hash());
                    for id in [
                        "aux", "extra", "m", "z", "t", "t_aux", "t_other", "f_add", "f_aux",
                        "f_call",
                    ] {
                        assert_eq!(other.revision(id), initial.revision(id));
                    }
                }
            }
        }
    }
}

#[test]
fn order_of_substructure_is_semantic_and_not_sorted() {
    let initial = accept(support::qualified_calls());
    let original = initial.program().clone();
    let mut reordered = original.clone();
    reordered
        .functions
        .iter_mut()
        .find(|f| f.id == "f_add")
        .unwrap()
        .params
        .swap(0, 1);
    let changed = accept(reordered);
    assert_ne!(changed.hash(), initial.hash());
    assert_ne!(changed.revision("f_add"), initial.revision("f_add"));

    let mut reordered = original.clone();
    let f = reordered
        .functions
        .iter_mut()
        .find(|f| f.id == "f_add")
        .unwrap();
    // Both lets are independently in scope, so changing their order is legal.
    f.body[1] = Stmt::Let {
        binding: binding("second", "second", primitive(Primitive::U32)),
        value: read("b"),
    };
    let baseline = accept(reordered.clone());
    reordered
        .functions
        .iter_mut()
        .find(|f| f.id == "f_add")
        .unwrap()
        .body
        .swap(0, 1);
    let changed = accept(reordered);
    assert_ne!(changed.hash(), baseline.hash());

    let mut reordered = original.clone();
    let f = reordered
        .functions
        .iter_mut()
        .find(|f| f.id == "f_call")
        .unwrap();
    if let Stmt::Return(Expr::Call { args, .. }) = &mut f.body[0] {
        args.swap(0, 1);
    } else {
        panic!("fixture");
    }
    let changed = accept(reordered);
    assert_ne!(changed.hash(), initial.hash());
    assert_ne!(changed.revision("f_call"), initial.revision("f_call"));

    let mut operands = support::add();
    let baseline = accept(operands.clone());
    if let Stmt::Return(Expr::Binary { left, right, .. }) = &mut operands.functions[0].body[0] {
        std::mem::swap(left, right);
    } else {
        panic!("fixture");
    }
    let changed = accept(operands);
    assert_ne!(changed.hash(), baseline.hash());
}

#[test]
fn revision_excludes_referent_contents_and_includes_recorded_refs() {
    let original = support::qualified_calls();
    let baseline = accept(original.clone());
    let mut changed = original.clone();
    changed.functions[0].body = vec![Stmt::Return(int(Primitive::U32, "0"))];
    let changed = accept(changed);
    assert_ne!(changed.revision("f_add"), baseline.revision("f_add"));
    assert_eq!(changed.revision("f_call"), baseline.revision("f_call"));
    assert_eq!(changed.revision("m"), baseline.revision("m"));
    assert_ne!(changed.hash(), baseline.hash());
    assert_edges(
        changed.dependencies("f_add"),
        &[
            ("f_add", "m", "membership"),
            ("f_add", "t", "type_use"),
            ("f_add", "t_other", "type_use"),
        ],
    );

    let mut changed = original.clone();
    changed.types[0].name = "Amount".into();
    let changed = accept(changed);
    assert_ne!(changed.revision("t"), baseline.revision("t"));
    assert_eq!(changed.revision("f_add"), baseline.revision("f_add"));
    assert_ne!(changed.hash(), baseline.hash());

    let mut changed = original.clone();
    changed.functions[0].params[0].ty = primitive(Primitive::U32);
    let changed = accept(changed);
    assert_ne!(changed.revision("f_add"), baseline.revision("f_add"));
    assert_ne!(changed.hash(), baseline.hash());
    assert_eq!(baseline.hash(), accept(original).hash());
}

#[test]
fn all_integer_literal_boundaries_and_decimal_spelling() {
    // Exact mathematical limits calculated from the signedness/width in §3.
    // i128 can represent either boundary and a one-step excursion for all 8 types.
    for (ty, bits, signed) in [
        (Primitive::U8, 8, false),
        (Primitive::U16, 16, false),
        (Primitive::U32, 32, false),
        (Primitive::U64, 64, false),
        (Primitive::I8, 8, true),
        (Primitive::I16, 16, true),
        (Primitive::I32, 32, true),
        (Primitive::I64, 64, true),
    ] {
        let (min, max) = if signed {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        } else {
            (0, (1i128 << bits) - 1)
        };
        for value in [min, min + 1, max - 1, max, 0, 1] {
            accepts_in_both_paths(one_function(primitive(ty), int(ty, &value.to_string())));
        }
        for value in [min - 1, max + 1] {
            rejects(one_function(primitive(ty), int(ty, &value.to_string())));
        }
        for value in [
            "",
            "-",
            "+0",
            "+1",
            "-0",
            "00",
            "01",
            "-01",
            " 1",
            "1 ",
            "1\n",
            "1.0",
            "1e0",
            "0x1",
            "١",
            "１",
            "−1",
            "1_0",
            "18446744073709551615000000",
        ] {
            rejects(one_function(primitive(ty), int(ty, value)));
        }
    }
    for ty in [Primitive::Bool, Primitive::Unit] {
        rejects(one_function(primitive(ty), int(ty, "0")));
    }
}

#[test]
fn exhaustive_binary_operator_type_matrix() {
    let scalars = [
        (Primitive::U8, int(Primitive::U8, "0")),
        (Primitive::U16, int(Primitive::U16, "0")),
        (Primitive::U32, int(Primitive::U32, "0")),
        (Primitive::U64, int(Primitive::U64, "0")),
        (Primitive::I8, int(Primitive::I8, "0")),
        (Primitive::I16, int(Primitive::I16, "0")),
        (Primitive::I32, int(Primitive::I32, "0")),
        (Primitive::I64, int(Primitive::I64, "0")),
        (Primitive::Bool, Expr::Bool(false)),
        (Primitive::Unit, Expr::Unit),
    ];
    let ops = [
        Op::Add,
        Op::Sub,
        Op::Mul,
        Op::Div,
        Op::Eq,
        Op::Lt,
        Op::And,
        Op::Or,
    ];
    for op in ops {
        for (left_ty, left) in &scalars {
            for (right_ty, right) in &scalars {
                let integer = !matches!(left_ty, Primitive::Bool | Primitive::Unit);
                let same = left_ty == right_ty;
                let output = match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div if same && integer => Some(*left_ty),
                    Op::Eq if same => Some(Primitive::Bool),
                    Op::Lt if same && integer => Some(Primitive::Bool),
                    Op::And | Op::Or if same && *left_ty == Primitive::Bool => {
                        Some(Primitive::Bool)
                    }
                    _ => None,
                };
                let expr = binary(op, left.clone(), right.clone());
                if let Some(ty) = output {
                    accepts_in_both_paths(one_function(primitive(ty), expr.clone()));
                    let wrong_ty = if ty == Primitive::Bool {
                        Primitive::U8
                    } else {
                        Primitive::Bool
                    };
                    rejects(one_function(primitive(wrong_ty), expr));
                } else {
                    rejects(one_function(primitive(*left_ty), expr));
                }
            }
        }
    }
}

#[test]
fn arithmetic_faults_are_type_correct_candidates_in_m1() {
    for (ty, op, left, right) in [
        (Primitive::U8, Op::Add, "255", "1"),
        (Primitive::U8, Op::Sub, "0", "1"),
        (Primitive::U8, Op::Mul, "255", "255"),
        (Primitive::U8, Op::Div, "1", "0"),
        (Primitive::I8, Op::Div, "-128", "-1"),
    ] {
        accepts_in_both_paths(one_function(
            primitive(ty),
            binary(op, int(ty, left), int(ty, right)),
        ));
    }
}

#[test]
fn identifier_and_name_grammar_boundaries() {
    for spelling in ["A", "_", "a_0", &"x".repeat(64)] {
        let mut program = support::empty();
        program.modules.push(module(spelling, spelling, &[]));
        accepts_in_both_paths(program);
    }
    for spelling in [
        "",
        "0a",
        "a-b",
        "a b",
        "a.",
        "a\n",
        "a\0",
        "aé",
        "é",
        &"x".repeat(65),
    ] {
        let mut program = support::empty();
        program.modules.push(module(spelling, "valid", &[]));
        rejects(program);
        let mut program = support::empty();
        program.modules.push(module("valid", spelling, &[]));
        rejects(program);
        let mut program = support::add();
        program.functions[0].params[0].name = spelling.into();
        rejects(program);
        let mut program = support::add();
        program.functions[0].params[0].id = spelling.into();
        rejects(program);
        let mut program = support::scalar_aliases();
        program.types[0].name = spelling.into();
        rejects(program);
        let mut program = support::add();
        program.functions[0].name = spelling.into();
        rejects(program);
    }
}

#[test]
fn all_id_kinds_share_namespace_and_members_share_names() {
    let base = support::qualified_calls();
    let mut program = base.clone();
    program.modules[1].id = "m".into();
    rejects(program);
    let mut program = base.clone();
    program.modules[1].name = program.modules[0].name.clone();
    rejects(program);
    let mut program = base.clone();
    program.types[1].id = program.functions[0].id.clone();
    rejects(program);
    let mut program = base.clone();
    program.types[1].name = program.types[0].name.clone();
    rejects(program);
    let mut program = base.clone();
    program.functions[1].id = program.functions[0].id.clone();
    rejects(program);
    let mut program = base.clone();
    program.functions[1].module = "m".into();
    program.functions[1].name = "add".into();
    rejects(program);
    let mut program = base.clone();
    program.functions[1]
        .params
        .push(binding("a", "another", primitive(Primitive::U32)));
    rejects(program);
    let mut program = base.clone();
    program.functions[0].params[1].name = program.functions[0].params[0].name.clone();
    rejects(program);
    let mut program = base.clone();
    program.functions[0].body.insert(
        0,
        Stmt::Let {
            binding: binding("unused", "a", primitive(Primitive::U32)),
            value: read("a"),
        },
    );
    rejects(program);
    let mut program = base;
    program.functions[0].body.insert(
        0,
        Stmt::Let {
            binding: binding("second", "another", primitive(Primitive::U32)),
            value: read("a"),
        },
    );
    rejects(program);
}

#[test]
fn all_reference_classes_reject_dangling_and_wrong_kind_targets() {
    let base = support::qualified_calls();
    for target in ["unknown", "f_add", "t", "a"] {
        let mut invalid = base.clone();
        invalid.types[0].module = target.into();
        rejects(invalid);
        let mut invalid = base.clone();
        invalid.functions[0].module = target.into();
        rejects(invalid);
        let mut invalid = base.clone();
        invalid.modules[1].imports.push(target.into());
        rejects(invalid);
    }
    for target in ["unknown", "m", "f_add", "a"] {
        let mut invalid = base.clone();
        invalid.functions[0].params[0].ty = named(target);
        rejects(invalid);
        let mut invalid = base.clone();
        invalid.functions[0].body.insert(
            0,
            Stmt::Let {
                binding: binding("new_local", "new_local", named(target)),
                value: read("a"),
            },
        );
        rejects(invalid);
    }
    for target in ["unknown", "t", "m", "a"] {
        let mut invalid = base.clone();
        invalid.functions[1].body = vec![Stmt::Return(call(
            target,
            vec![int(Primitive::U32, "1"), int(Primitive::U32, "2")],
        ))];
        rejects(invalid);
    }
    for target in ["unknown", "t", "m", "f_add", "first", "second"] {
        let mut invalid = base.clone();
        invalid.functions[0].body.insert(
            0,
            Stmt::Let {
                binding: binding("new_local", "new_local", primitive(Primitive::U32)),
                value: read(target),
            },
        );
        rejects(invalid);
    }
}

#[test]
fn module_import_visibility_and_cycles() {
    let mut missing_import = support::qualified_calls();
    missing_import.modules[1].imports.retain(|id| id != "m");
    // Transitive import via aux is insufficient; both call and type references
    // independently require direct access.
    missing_import.modules[2].imports = vec!["m".into()];
    rejects(missing_import.clone());

    let mut inaccessible_call = missing_import.clone();
    inaccessible_call.functions[1].result = primitive(Primitive::U32);
    rejects(inaccessible_call);

    let mut inaccessible_type = missing_import;
    inaccessible_type.functions[1].body = vec![Stmt::Return(int(Primitive::U32, "0"))];
    rejects(inaccessible_type.clone());
    inaccessible_type.functions[1].result = primitive(Primitive::U32);
    accepts_in_both_paths(inaccessible_type);

    let mut invalid = support::qualified_calls();
    invalid.modules[1].imports.push("m".into());
    rejects(invalid);
    let mut invalid = support::qualified_calls();
    invalid.modules[0].imports.push("m".into());
    rejects(invalid);

    let mut legal_cycle = support::qualified_calls();
    legal_cycle.modules[0].imports.push("z".into());
    accepts_in_both_paths(legal_cycle);
}

#[test]
fn local_scope_order_and_body_shapes() {
    let mut self_reference = support::locals();
    if let Stmt::Let { value, .. } = &mut self_reference.functions[0].body[0] {
        *value = read("first");
    }
    rejects(self_reference);
    let mut forward_reference = support::locals();
    if let Stmt::Let { value, .. } = &mut forward_reference.functions[0].body[0] {
        *value = read("second");
    }
    rejects(forward_reference);
    let mut mismatch = support::locals();
    if let Stmt::Let { value, .. } = &mut mismatch.functions[0].body[0] {
        *value = Expr::Bool(true);
    }
    rejects(mismatch);
    let mut two_returns = support::add();
    two_returns.functions[0].body.push(Stmt::Return(read("a")));
    rejects(two_returns);
    let mut statement_after_return = support::add();
    statement_after_return.functions[0].body.push(Stmt::Let {
        binding: binding("local", "local", primitive(Primitive::U32)),
        value: read("a"),
    });
    rejects(statement_after_return);
    let mut missing_return = support::locals();
    missing_return.functions[0].body.pop();
    rejects(missing_return);
    let mut name_instead_of_id = support::locals();
    name_instead_of_id.functions[0].params[0].name = "sample".into();
    name_instead_of_id.functions[0].body[0] = Stmt::Let {
        binding: binding("first", "first", named("t")),
        value: read("sample"),
    };
    rejects(name_instead_of_id);
}

#[test]
fn calls_are_positional_and_indirect_recursion_is_rejected() {
    let mut program = support::qualified_calls();
    program.functions[0].params[1].ty = primitive(Primitive::Bool);
    program.functions[0].body = vec![Stmt::Return(read("a"))];
    program.functions[1].body = vec![Stmt::Return(call(
        "f_add",
        vec![int(Primitive::U32, "1"), Expr::Bool(true)],
    ))];
    accepts_in_both_paths(program.clone());
    let mut invalid = program.clone();
    invalid.functions[1].body = vec![Stmt::Return(call(
        "f_add",
        vec![Expr::Bool(true), int(Primitive::U32, "1")],
    ))];
    rejects(invalid);
    let mut invalid = program.clone();
    invalid.functions[1].body = vec![Stmt::Return(call(
        "f_add",
        vec![int(Primitive::U32, "1"), Expr::Bool(true), Expr::Unit],
    ))];
    rejects(invalid);
    let mut invalid = program;
    invalid.modules[0].imports = vec!["z".into()];
    invalid.functions[0].body = vec![Stmt::Return(call("f_call", vec![]))];
    rejects(invalid);

    // Three-node cycle with no import restriction, all signatures well typed.
    let mut cycle = one_function(primitive(Primitive::Unit), call("g", vec![]));
    cycle.functions.push(function(
        "g",
        "m",
        "g",
        vec![],
        primitive(Primitive::Unit),
        vec![Stmt::Return(call("h", vec![]))],
    ));
    cycle.functions.push(function(
        "h",
        "m",
        "h",
        vec![],
        primitive(Primitive::Unit),
        vec![Stmt::Return(call("f", vec![]))],
    ));
    rejects(cycle);
}

#[test]
fn schema_versions_are_checked_in_all_entity_records() {
    for version in [0, 2, u32::MAX] {
        let base = support::qualified_calls();
        let mut program = base.clone();
        program.schema = version;
        rejects(program);
        let mut program = base.clone();
        program.modules[0].schema = version;
        rejects(program);
        let mut program = base.clone();
        program.types[0].schema = version;
        rejects(program);
        let mut program = base;
        program.functions[0].schema = version;
        rejects(program);
    }
}

#[test]
fn invalid_json_text_and_closed_schema_shapes() {
    let bad_inputs: &[&[u8]] = &[
        b"", b"{", b"null", b"[]", b"\xff", b"\xef\xbb\xbf{}",
        br#"{"schema":1,"modules":[],"types":[],"functions":[]}{}"#,
        br#"{"schema":1,"modules":[],"types":[],"functions":[]}x"#,
        br#"{"schema":1,"schema":1,"modules":[],"types":[],"functions":[]}"#,
        br#"{"schema":1,"modules":[],"types":[],"functions":[],"verified":true}"#,
        br#"{"schema":1,"modules":[],"types":[],"functions":[],"hash":"fake"}"#,
        br#"{"schema":1,"modules":[],"types":[],"functions":[],"evidence":[]}"#,
        br#"{"schema":1,"modules":[],"types":[]}"#,
        br#"{"schema":1.0,"modules":[],"types":[],"functions":[]}"#,
        br#"{"schema":-1,"modules":[],"types":[],"functions":[]}"#,
        br#"{"schema":4294967296,"modules":[],"types":[],"functions":[]}"#,
        br#"{"schema":"1","modules":[],"types":[],"functions":[]}"#,
        br#"{"schema":1,"modules":null,"types":[],"functions":[]}"#,
        br#"[1,[],[],[]]"#,
        br#"{"schema":1,"modules":[[1,"m","m",[]]],"types":[],"functions":[]}"#,
        br#"{"schema":1,"modules":[{"schema":1,"id":"m","id":"m","name":"m","imports":[]}],"types":[],"functions":[]}"#,
        br#"{"schema":1,"modules":[{"schema":1,"id":"m","name":"m","imports":[],"extra":0}],"types":[],"functions":[]}"#,
    ];
    for input in bad_inputs {
        diagnostic(Snapshot::from_json(input));
    }
    let base = serde_json::to_value(support::scalar_aliases()).unwrap();
    let mut mutated = Vec::new();
    for (pointer, replacement) in [
        ("/modules/0", json!([1, "m", "arithmetic", []])),
        ("/types/0", json!([1, "t", "m", "Count", "u32"])),
        ("/functions/0", json!(null)),
        ("/functions/0/params/0", json!(["a","a",{"named":"t"}])),
        ("/functions/0/params/0/ty", json!({"primitive":"U32"})),
        (
            "/functions/0/params/0/ty",
            json!({"primitive":"u32","named":"t"}),
        ),
        ("/functions/0/params/0/ty", json!("u32")),
        (
            "/functions/0/body/0",
            json!({"return":{"read":"a"},"let":{}}),
        ),
        (
            "/functions/0/body/0",
            json!({"return":{"int":{"ty":"u32","value":0}}}),
        ),
        (
            "/functions/0/body/0",
            json!({"return":{"int":{"ty":"u32","value":"0","junk":true}}}),
        ),
        ("/functions/0/body/0", json!({"return":{"int":["u32","0"]}})),
        ("/functions/0/body/0", json!({"return":{"bool":1}})),
        ("/functions/0/body/0", json!({"return":{"unit":null}})),
        (
            "/functions/0/body/0",
            json!({"return":{"binary":{"op":"add","left":{"read":"a"},"right":{"read":"b"},"type":"u32"}}}),
        ),
        (
            "/functions/0/body/0",
            json!({"return":{"binary":["add",{"read":"a"},{"read":"b"}]}}),
        ),
        (
            "/functions/0/body/0",
            json!({"return":{"binary":{"op":"ADD","left":{"read":"a"},"right":{"read":"b"}}}}),
        ),
        (
            "/functions/0/body/0",
            json!({"let":{"binding":{"id":"local","name":"local","ty":{"primitive":"u32"}},"value":{"read":"a"},"extra":0}}),
        ),
        (
            "/functions/0/body/0",
            json!({"let":[{"id":"local","name":"local","ty":{"primitive":"u32"}},{"read":"a"}]}),
        ),
        (
            "/functions/0/body/0",
            json!({"return":{"call":{"function":"f_add","args":[],"extra":0}}}),
        ),
    ] {
        let mut value = base.clone();
        *value.pointer_mut(pointer).expect("test pointer") = replacement;
        mutated.push(value);
    }
    for (pointer, key) in [
        ("/types/0", "repr"),
        ("/functions/0", "module"),
        ("/functions/0/params/0", "ty"),
        ("/functions/0/body/0/return/binary", "right"),
    ] {
        let mut value = base.clone();
        value
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(key);
        mutated.push(value);
    }
    for value in mutated {
        diagnostic(Snapshot::from_json(&serde_json::to_vec(&value).unwrap()));
    }
    let canonical = accept(support::add()).canonical_json();
    let text = String::from_utf8(canonical).unwrap();
    for (from, to) in [
        (r#""id":"a""#, r#""id":"a","id":"a""#),
        (r#""op":"add""#, r#""op":"add","op":"add""#),
        (r#""read":"a""#, r#""read":"a","read":"a""#),
    ] {
        assert!(text.contains(from));
        let duplicate = text.replacen(from, to, 1);
        diagnostic(Snapshot::from_json(duplicate.as_bytes()));
    }
    // Structurally valid unit result distinguishes a unit-tag shape error from
    // an otherwise well-formed expression that merely has the wrong return type.
    let good = one_function(primitive(Primitive::Unit), Expr::Unit);
    let canonical = accept(good).canonical_json();
    let replaced = String::from_utf8(canonical)
        .unwrap()
        .replace(r#""return":"unit""#, r#""return":{"unit":null}"#);
    diagnostic(Snapshot::from_json(replaced.as_bytes()));
}

#[test]
fn depth_and_input_size_limits() {
    // Root depth is 1, nesting by a binary left subtree adds one.
    let mut expression = int(Primitive::U32, "0");
    for _ in 1..32 {
        expression = binary(Op::Add, expression, int(Primitive::U32, "0"));
    }
    accepts_in_both_paths(one_function(primitive(Primitive::U32), expression.clone()));
    rejects(one_function(
        primitive(Primitive::U32),
        binary(Op::Add, expression, int(Primitive::U32, "0")),
    ));

    // A nested call grows JSON nesting through both argument arrays and variant
    // objects. An expression at the exact semantic limit remains decodable.
    let mut expr = int(Primitive::U32, "0");
    for _ in 1..32 {
        expr = call("id_u32", vec![expr]);
    }
    let mut program = one_function(primitive(Primitive::U32), expr.clone());
    program.functions.push(function(
        "id_u32",
        "m",
        "id_u32",
        vec![binding("x", "x", primitive(Primitive::U32))],
        primitive(Primitive::U32),
        vec![Stmt::Return(read("x"))],
    ));
    accepts_in_both_paths(program.clone());
    program.functions[0].body = vec![Stmt::Return(call("id_u32", vec![expr]))];
    rejects(program);

    let mut malformed = b"[".repeat(200);
    malformed.extend(b"]".repeat(200));
    diagnostic(Snapshot::from_json(&malformed));
    let canonical = accept(support::empty()).canonical_json();
    let mut padded = canonical.clone();
    padded.resize(8 * 1024 * 1024, b' ');
    assert_eq!(decode(&padded).canonical_json(), canonical);
    padded.push(b' ');
    diagnostic(Snapshot::from_json(&padded));
}

#[test]
fn recursion_diagnostic_does_not_blame_cycle_dependency() {
    // z calls itself and the innocent function a. In a Kahn traversal of
    // caller -> callee edges, both can remain after removing indegree-zero
    // nodes. Only z participates in the cycle.
    let mut program = one_function(primitive(Primitive::U32), int(Primitive::U32, "0"));
    program.functions[0].id = "a".into();
    program.functions[0].name = "a".into();
    program.functions.push(function(
        "z",
        "m",
        "z",
        vec![],
        primitive(Primitive::U32),
        vec![Stmt::Return(binary(
            Op::Add,
            call("z", vec![]),
            call("a", vec![]),
        ))],
    ));
    let err = diagnostic(Snapshot::accept(program));
    if let Some(entity) = err["entity"].as_str() {
        assert_eq!(
            entity, "z",
            "diagnostic must identify a cycle member or the graph: {err}"
        );
    }
}

#[test]
fn oversized_canonical_program_rejected_before_snapshot_acceptance() {
    let mut program = support::empty();
    // More than 8 MiB of valid records (each ID/name is exactly 64 ASCII
    // characters). A detached program cannot bypass the serialized size limit.
    let prefix = "x".repeat(59);
    for i in 0..50_000 {
        let id = format!("{prefix}{i:05}");
        program.modules.push(module(&id, &id, &[]));
    }
    let bytes = serde_json::to_vec(&program).unwrap();
    assert!(bytes.len() > 8 * 1024 * 1024);
    diagnostic(Snapshot::accept(program));
    diagnostic(Snapshot::from_json(&bytes));
}

#[test]
fn rejected_candidates_report_paths_in_submitted_order() {
    let mut invalid = support::empty();
    invalid.modules = vec![module("z", "z", &[]), module("a", "a", &[])];
    invalid.modules[0].schema = 2;
    let bytes = serde_json::to_vec(&invalid).unwrap();
    for err in [
        diagnostic(Snapshot::accept(invalid)),
        diagnostic(Snapshot::from_json(&bytes)),
    ] {
        assert_eq!(
            err["path"], "/modules/0/schema",
            "path must locate the submitted invalid module"
        );
        assert_eq!(err["entity"], "z");
    }
}

#[test]
fn canonical_wire_shapes_cover_all_expression_and_statement_variants() {
    // A deliberately specific expected encoding covers fields and ordering not
    // exercised by the add golden vector (aliases, lets, calls and literals).
    let mut program = support::scalar_aliases();
    program.functions[0].params.clear();
    program.functions[0].body = vec![
        Stmt::Let {
            binding: binding("n", "n", named("t")),
            value: int(Primitive::U32, "9"),
        },
        Stmt::Let {
            binding: binding("flag", "flag", primitive(Primitive::Bool)),
            value: Expr::Bool(true),
        },
        Stmt::Let {
            binding: binding("unused", "unused", primitive(Primitive::Unit)),
            value: Expr::Unit,
        },
        Stmt::Return(call("identity", vec![read("n")])),
    ];
    program.functions.push(function(
        "identity",
        "m",
        "identity",
        vec![binding("x", "x", named("t"))],
        named("t_other"),
        vec![Stmt::Return(read("x"))],
    ));
    let expected = concat!(
        r#"{"schema":1,"modules":[{"schema":1,"id":"m","name":"arithmetic","imports":[]}],"types":["#,
        r#"{"schema":1,"id":"t","module":"m","name":"Count","repr":"u32"},"#,
        r#"{"schema":1,"id":"t_other","module":"m","name":"Other","repr":"u32"}],"functions":["#,
        r#"{"schema":1,"id":"f_add","module":"m","name":"add","params":[],"result":{"named":"t_other"},"body":["#,
        r#"{"let":{"binding":{"id":"n","name":"n","ty":{"named":"t"}},"value":{"int":{"ty":"u32","value":"9"}}}},"#,
        r#"{"let":{"binding":{"id":"flag","name":"flag","ty":{"primitive":"bool"}},"value":{"bool":true}}},"#,
        r#"{"let":{"binding":{"id":"unused","name":"unused","ty":{"primitive":"unit"}},"value":"unit"}},"#,
        r#"{"return":{"call":{"function":"identity","args":[{"read":"n"}]}}}]},"#,
        r#"{"schema":1,"id":"identity","module":"m","name":"identity","params":[{"id":"x","name":"x","ty":{"named":"t"}}],"#,
        r#""result":{"named":"t_other"},"body":[{"return":{"read":"x"}}]}]}"#,
    );
    let snapshot = accept(program);
    assert_eq!(
        String::from_utf8(snapshot.canonical_json()).unwrap(),
        expected
    );
    assert_eq!(decode(expected.as_bytes()).hash(), snapshot.hash());
}

#[test]
fn all_three_function_call_graphs_match_independent_reachability() {
    // Exhaust all 2^9 possible directed graphs (including self-edges) on
    // three functions. Compute transitive reachability by the independent
    // Floyd-Warshall rule; a graph is cyclic iff a diagonal becomes true.
    let ids = ["f0", "f1", "f2"];
    for mask in 0..(1u16 << 9) {
        let mut program = support::empty();
        program.modules.push(module("m", "m", &[]));
        let mut adjacency = [[false; 3]; 3];
        let mut expected = Vec::new();
        for (source, id) in ids.iter().enumerate() {
            let mut expr = int(Primitive::U32, "0");
            expected.push((*id, "m", "membership"));
            for (target, callee) in ids.iter().enumerate() {
                if mask & (1 << (source * 3 + target)) != 0 {
                    adjacency[source][target] = true;
                    expected.push((*id, *callee, "call"));
                    expr = binary(Op::Add, expr, call(callee, vec![]));
                }
            }
            program.functions.push(function(
                id,
                "m",
                id,
                vec![],
                primitive(Primitive::U32),
                vec![Stmt::Return(expr)],
            ));
        }
        let mut reachability = adjacency;
        for k in 0..3 {
            for i in 0..3 {
                for j in 0..3 {
                    reachability[i][j] |= reachability[i][k] && reachability[k][j];
                }
            }
        }
        let has_cycle = (0..3).any(|i| reachability[i][i]);
        if has_cycle {
            rejects(program);
        } else {
            let snapshot = accepts_in_both_paths(program);
            for id in ids {
                let forward: Vec<_> = expected
                    .iter()
                    .copied()
                    .filter(|(s, _, _)| *s == id)
                    .collect();
                let reverse: Vec<_> = expected
                    .iter()
                    .copied()
                    .filter(|(_, t, _)| *t == id)
                    .collect();
                assert_edges(snapshot.dependencies(id), &forward);
                assert_edges(snapshot.dependents(id), &reverse);
            }
        }
    }
}

#[test]
fn error_paths_preserve_submitted_type_function_and_import_order() {
    let mut invalid_type = support::scalar_aliases();
    invalid_type.types.reverse();
    invalid_type.types[0].schema = 2;
    let mut invalid_function = support::qualified_calls();
    invalid_function.functions.reverse();
    invalid_function.functions[0].schema = 2;
    let mut invalid_import = support::qualified_calls();
    invalid_import.modules[1].imports = vec!["absent".into(), "aux".into()];
    for (program, path) in [
        (invalid_type, "/types/0/schema"),
        (invalid_function, "/functions/0/schema"),
        (invalid_import, "/modules/1/imports/0"),
    ] {
        let bytes = serde_json::to_vec(&program).unwrap();
        assert_eq!(diagnostic(Snapshot::accept(program))["path"], path);
        assert_eq!(diagnostic(Snapshot::from_json(&bytes))["path"], path);
    }
}
