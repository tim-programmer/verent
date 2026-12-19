//! Independent M8a L1 schema-4 validation, execution, fault, verifier-guard, keyword,
//! depth-limit, and `.vrn` round-trip tests. Expectations derive strictly from
//! `docs/SPECIFICATION.md` §16 and `docs/DECISIONS.md` D033 (without inspecting `src/`).

use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};
use verent::{
    emit_smt2, execute, export_source, import_source, verify_function, Binding, Bounds, Diagnostic,
    Expr, FieldDef, FieldInit, Function, L1Type, MatchArm, Module, Op, Pred, Primitive, Program,
    Snapshot, SolverOption, Stmt, TypeDef, TypeRef, Value, VariantDef, VerifyOptions,
};

const M1_ADD_SNAPSHOT_HASH: &str =
    "7411ee1a30f06554a5b47cfd5edf3b433d565398e4fc9e328f973c68ab522093";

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

fn load_src(src: &str) -> Snapshot {
    import_source(src, None).unwrap_or_else(|diag| {
        panic!(
            "valid L1 source rejected: {}\nsource:\n{src}",
            serde_json::to_string(&diag).unwrap()
        )
    })
}

fn reject_src(src: &str, label: &str) -> Diagnostic {
    match import_source(src, None) {
        Ok(snap) => panic!(
            "expected import failure for {label}, got {}",
            String::from_utf8_lossy(&snap.canonical_json())
        ),
        Err(diag) => diag,
    }
}

fn reject_program(program: Program, label: &str) -> Diagnostic {
    match Snapshot::accept(program) {
        Ok(snap) => panic!(
            "expected accept failure for {label}, got {}",
            String::from_utf8_lossy(&snap.canonical_json())
        ),
        Err(diag) => diag,
    }
}

fn reject_json(bytes: &[u8], label: &str) -> Diagnostic {
    match Snapshot::from_json(bytes) {
        Ok(snap) => panic!(
            "expected JSON decode failure for {label}, got {}",
            String::from_utf8_lossy(&snap.canonical_json())
        ),
        Err(diag) => diag,
    }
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
    let mut obj_start = None;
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
                    items.push(&canonical[obj_start.take().unwrap()..=i]);
                }
            }
            b']' if depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    items
}

fn assert_schema4_hashes(snap: &Snapshot, label: &str) {
    let wire_bytes = snap.canonical_json();
    let wire = std::str::from_utf8(&wire_bytes).expect("UTF-8 canonical JSON");
    assert_eq!(
        snap.hash(),
        sha256_domain(b"verent:snapshot:4\0", wire.as_bytes()),
        "root snapshot hash mismatch for {label}"
    );
    for raw in extract_raw_objects_in_array(wire, "types") {
        let j: Json = serde_json::from_str(raw).unwrap();
        let id = j["id"].as_str().unwrap();
        let schema = j["schema"].as_u64().unwrap();
        let dom = format!("verent:type:{schema}\0");
        assert_eq!(
            snap.revision(id),
            Some(sha256_domain(dom.as_bytes(), raw.as_bytes()).as_str()),
            "type revision mismatch for {label}/{id}"
        );
    }
    for raw in extract_raw_objects_in_array(wire, "functions") {
        let j: Json = serde_json::from_str(raw).unwrap();
        let id = j["id"].as_str().unwrap();
        let schema = j["schema"].as_u64().unwrap();
        let dom = format!("verent:function:{schema}\0");
        assert_eq!(
            snap.revision(id),
            Some(sha256_domain(dom.as_bytes(), raw.as_bytes()).as_str()),
            "function revision mismatch for {label}/{id}"
        );
    }
}

fn round_trip_snapshot(snap: &Snapshot, label: &str) -> Snapshot {
    let (vrn, manifest) = export_source(snap).unwrap_or_else(|d| {
        panic!(
            "export failed for {label}: {}",
            serde_json::to_string(&d).unwrap()
        )
    });
    let man_json: Json = serde_json::from_slice(&manifest).expect("manifest JSON");
    assert_eq!(man_json["schema"], 1, "manifest stays schema 1 for {label}");

    let restored = import_source(&vrn, Some(&manifest)).unwrap_or_else(|d| {
        panic!(
            "re-import failed for {label}: {}\nsource:\n{vrn}",
            serde_json::to_string(&d).unwrap()
        )
    });
    assert_eq!(restored.canonical_json(), snap.canonical_json(), "{label}");
    assert_eq!(restored.hash(), snap.hash(), "{label}");
    for f in &snap.program().functions {
        assert_eq!(
            restored.revision(&f.id),
            snap.revision(&f.id),
            "{label}/{}",
            f.id
        );
    }
    for t in &snap.program().types {
        assert_eq!(
            restored.revision(&t.id),
            snap.revision(&t.id),
            "{label}/{}",
            t.id
        );
    }
    let decoded = Snapshot::from_json(&snap.canonical_json()).unwrap_or_else(|d| {
        panic!(
            "from_json failed for {label}: {}",
            serde_json::to_string(&d).unwrap()
        )
    });
    assert_eq!(decoded.hash(), snap.hash(), "{label}");

    let (vrn2, man2) = export_source(&restored).expect("re-export");
    assert_eq!(vrn2, vrn, "export not idempotent for {label}");
    assert_eq!(man2, manifest, "manifest not idempotent for {label}");
    restored
}

fn fn_id(snap: &Snapshot, module: &str, name: &str) -> String {
    snap.resolve(module, name)
        .unwrap_or_else(|| panic!("missing {module}.{name}"))
        .to_string()
}

fn u16_val(v: i128) -> Value {
    Value::Int {
        ty: Primitive::U16,
        value: v,
    }
}

fn u32_val(v: i128) -> Value {
    Value::Int {
        ty: Primitive::U32,
        value: v,
    }
}

const L1_FULL_SRC: &str = r#"
module l1;

type Header = record { magic: u16, version: u8, length: u16 };
type Window = array<u16, 4>;
type PacketResult = enum { Ok(u16), Err(u8) };
type UpdateState = enum { Idle, Ready, Done };

fn make_header(m: u16, v: u8, len: u16) -> Header {
    return Header { magic: m, version: v, length: len };
}

fn header_len(hdr: Header) -> u16 {
    return hdr.length;
}

fn passthrough_header(hdr: Header) -> Header {
    return hdr;
}

fn make_window(a: u16, b: u16, c: u16, d: u16) -> Window {
    return [a, b, c, d];
}

fn get_at_u32(win: Window, idx: u32) -> u16 {
    return win[idx];
}

fn get_at_i32(win: Window, idx: i32) -> u16 {
    return win[idx];
}

fn wrap_ok(v: u16) -> PacketResult {
    return PacketResult::Ok(v);
}

fn wrap_err(code: u8) -> PacketResult {
    return PacketResult::Err(code);
}

fn unwrap_or_zero(res: PacketResult) -> u16 {
    return match res {
        Ok(v) => v,
        Err(e) => 0u16
    };
}

fn unwrap_typed(res: PacketResult) -> u16 {
    return match res {
        Ok(v: u16) => v,
        Err(e: u8) => widen<u16>(e)
    };
}

fn state_code(st: UpdateState) -> u8 {
    return match st {
        Idle => 0u8,
        Ready => 1u8,
        Done => 2u8
    };
}

fn idle_state() -> UpdateState {
    return UpdateState::Idle;
}

fn sum_window(win: Window) -> u32 {
    for i: u32 in 0u32..4u32 acc total: u32 = 0u32 invariant total <= 262140u32 {
        total + widen<u32>(win[i])
    }
    return total;
}

fn sum_range(start: u32, end: u32) -> u32 {
    for i: u32 in start..end acc total: u32 = 0u32 {
        total + i
    }
    return total;
}

fn bad_entry_invariant(n: u32) -> u32 {
    for i: u32 in 0u32..n acc total: u32 = 10u32 invariant total < 5u32 {
        total + 1u32
    }
    return total;
}

fn bad_step_invariant(n: u32) -> u32 {
    for i: u32 in 0u32..n acc total: u32 = 0u32 invariant total < 2u32 {
        total + 1u32
    }
    return total;
}

fn signed_range_sum(start: i64, end: i64) -> i64 {
    for i: i64 in start..end acc total: i64 = 0i64 {
        total + 1i64
    }
    return total;
}
"#;

#[test]
fn schema4_types_domain_hashes_backward_compat_and_full_round_trip() {
    let snap = load_src(L1_FULL_SRC);
    assert_eq!(snap.program().schema, 4);

    // Every L1 TypeDef carries schema 4, repr unit, bounds None.
    for name in ["Header", "Window", "PacketResult", "UpdateState"] {
        let td = snap
            .program()
            .types
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("missing type {name}"));
        assert_eq!(td.schema, 4, "{name}");
        assert_eq!(td.repr, Primitive::Unit, "{name}");
        assert!(td.bounds.is_none(), "{name}");
        assert!(td.l1.is_some(), "{name}");
    }

    // Even a function whose body is only `return hdr;` has schema 4 because its signature
    // references a schema-4 L1 type (§16.1).
    let pass_fn = snap
        .program()
        .functions
        .iter()
        .find(|f| f.name == "passthrough_header")
        .unwrap();
    assert_eq!(pass_fn.schema, 4);

    // Verify exact domain hashes (`verent:type:4\0`, `verent:function:4\0`, `verent:snapshot:4\0`).
    assert_schema4_hashes(&snap, "l1_full");
    round_trip_snapshot(&snap, "l1_full");

    // Backward compatibility: M1 add retains exact schema 1 bytes and hash.
    let m1 = Snapshot::accept(Program {
        schema: 1,
        modules: vec![Module {
            schema: 1,
            id: "mod_arithmetic".into(),
            name: "arithmetic".into(),
            imports: vec![],
        }],
        types: vec![],
        functions: vec![Function {
            schema: 1,
            id: "fn_add".into(),
            module: "mod_arithmetic".into(),
            name: "add".into(),
            params: vec![
                Binding {
                    id: "arg_a".into(),
                    name: "a".into(),
                    ty: TypeRef::Primitive(Primitive::U32),
                },
                Binding {
                    id: "arg_b".into(),
                    name: "b".into(),
                    ty: TypeRef::Primitive(Primitive::U32),
                },
            ],
            result: TypeRef::Primitive(Primitive::U32),
            body: vec![Stmt::Return(Expr::Binary {
                op: Op::Add,
                left: Box::new(Expr::Read("arg_a".into())),
                right: Box::new(Expr::Read("arg_b".into())),
            })],
            requires: vec![],
            ensures: vec![],
        }],
    })
    .unwrap();
    assert_eq!(m1.program().schema, 1);
    assert_eq!(m1.hash(), M1_ADD_SNAPSHOT_HASH);
    assert!(!std::str::from_utf8(&m1.canonical_json())
        .unwrap()
        .contains("\"l1\""));
}

#[test]
fn l1_execution_covers_records_arrays_enums_match_loops_and_explicit_faults() {
    let snap = load_src(L1_FULL_SRC);
    let win_ty_id = snap.resolve("l1", "Window").unwrap().to_string();
    let hdr_ty_id = snap.resolve("l1", "Header").unwrap().to_string();
    let res_ty_id = snap.resolve("l1", "PacketResult").unwrap().to_string();
    let st_ty_id = snap.resolve("l1", "UpdateState").unwrap().to_string();

    // Record construction & field access.
    let hdr = execute(
        &snap,
        &fn_id(&snap, "l1", "make_header"),
        &[
            u16_val(42),
            Value::Int {
                ty: Primitive::U8,
                value: 1,
            },
            u16_val(16),
        ],
        10_000,
    )
    .expect("make_header")
    .value;
    match &hdr {
        Value::Record { ty, fields } => {
            assert_eq!(ty, &hdr_ty_id);
            assert_eq!(fields.len(), 3);
        }
        other => panic!("expected Record, got {other:?}"),
    }
    assert_eq!(
        execute(&snap, &fn_id(&snap, "l1", "header_len"), &[hdr], 10_000)
            .expect("header_len")
            .value,
        u16_val(16)
    );

    // Array literal & indexing (0 and len-1 succeed; -1 and len fault `out_of_bounds`).
    let win = execute(
        &snap,
        &fn_id(&snap, "l1", "make_window"),
        &[u16_val(10), u16_val(20), u16_val(30), u16_val(40)],
        10_000,
    )
    .expect("make_window")
    .value;
    assert_eq!(
        execute(
            &snap,
            &fn_id(&snap, "l1", "get_at_u32"),
            &[win.clone(), u32_val(0)],
            10_000
        )
        .unwrap()
        .value,
        u16_val(10)
    );
    assert_eq!(
        execute(
            &snap,
            &fn_id(&snap, "l1", "get_at_u32"),
            &[win.clone(), u32_val(3)],
            10_000
        )
        .unwrap()
        .value,
        u16_val(40)
    );
    let oob_hi = execute(
        &snap,
        &fn_id(&snap, "l1", "get_at_u32"),
        &[win.clone(), u32_val(4)],
        10_000,
    )
    .expect_err("idx == len must fault");
    assert_eq!(oob_hi.code, "out_of_bounds");
    let oob_neg = execute(
        &snap,
        &fn_id(&snap, "l1", "get_at_i32"),
        &[
            win.clone(),
            Value::Int {
                ty: Primitive::I32,
                value: -1,
            },
        ],
        10_000,
    )
    .expect_err("idx == -1 must fault");
    assert_eq!(oob_neg.code, "out_of_bounds");

    // Enum variants (payload + unit) & exhaustive match.
    let ok_v = execute(
        &snap,
        &fn_id(&snap, "l1", "wrap_ok"),
        &[u16_val(99)],
        10_000,
    )
    .unwrap()
    .value;
    let err_v = execute(
        &snap,
        &fn_id(&snap, "l1", "wrap_err"),
        &[Value::Int {
            ty: Primitive::U8,
            value: 7,
        }],
        10_000,
    )
    .unwrap()
    .value;
    assert!(
        matches!(&ok_v, Value::Variant { ty, variant, payload: Some(_) } if ty == &res_ty_id && variant == "Ok")
    );
    assert_eq!(
        execute(
            &snap,
            &fn_id(&snap, "l1", "unwrap_or_zero"),
            &[ok_v.clone()],
            10_000
        )
        .unwrap()
        .value,
        u16_val(99)
    );
    assert_eq!(
        execute(
            &snap,
            &fn_id(&snap, "l1", "unwrap_or_zero"),
            &[err_v.clone()],
            10_000
        )
        .unwrap()
        .value,
        u16_val(0)
    );
    assert_eq!(
        execute(&snap, &fn_id(&snap, "l1", "unwrap_typed"), &[ok_v], 10_000)
            .unwrap()
            .value,
        u16_val(99)
    );
    assert_eq!(
        execute(&snap, &fn_id(&snap, "l1", "unwrap_typed"), &[err_v], 10_000)
            .unwrap()
            .value,
        u16_val(7)
    );

    let idle = execute(&snap, &fn_id(&snap, "l1", "idle_state"), &[], 10_000)
        .unwrap()
        .value;
    assert!(
        matches!(&idle, Value::Variant { ty, variant, payload: None } if ty == &st_ty_id && variant == "Idle")
    );
    assert_eq!(
        execute(&snap, &fn_id(&snap, "l1", "state_code"), &[idle], 10_000)
            .unwrap()
            .value,
        Value::Int {
            ty: Primitive::U8,
            value: 0
        }
    );

    // `for_range`: sum_window with passing invariant.
    let _ = win_ty_id;
    assert_eq!(
        execute(&snap, &fn_id(&snap, "l1", "sum_window"), &[win], 10_000)
            .unwrap()
            .value,
        u32_val(100)
    );
    // 0 iterations (start == end).
    assert_eq!(
        execute(
            &snap,
            &fn_id(&snap, "l1", "sum_range"),
            &[u32_val(5), u32_val(5)],
            10_000
        )
        .unwrap()
        .value,
        u32_val(0)
    );
    // Exact boundary: 1024 iterations succeeds.
    assert_eq!(
        execute(
            &snap,
            &fn_id(&snap, "l1", "sum_range"),
            &[u32_val(0), u32_val(1024)],
            100_000
        )
        .unwrap()
        .value,
        u32_val(1023 * 1024 / 2)
    );
    // 1025 iterations faults `loop_limit`.
    let over_limit = execute(
        &snap,
        &fn_id(&snap, "l1", "sum_range"),
        &[u32_val(0), u32_val(1025)],
        100_000,
    )
    .expect_err("1025 iters must fault loop_limit");
    assert_eq!(over_limit.code, "loop_limit");

    // start > end faults `loop_limit` (per §16.2 / D033).
    let reversed = execute(
        &snap,
        &fn_id(&snap, "l1", "sum_range"),
        &[u32_val(5), u32_val(4)],
        10_000,
    )
    .expect_err("start > end must fault loop_limit");
    assert_eq!(reversed.code, "loop_limit");

    // Large signed i64 span faults `loop_limit` without host overflow.
    let i64_span = execute(
        &snap,
        &fn_id(&snap, "l1", "signed_range_sum"),
        &[
            Value::Int {
                ty: Primitive::I64,
                value: i64::MIN as i128,
            },
            Value::Int {
                ty: Primitive::I64,
                value: i64::MAX as i128,
            },
        ],
        10_000,
    )
    .expect_err("i64::MIN..i64::MAX must fault loop_limit");
    assert_eq!(i64_span.code, "loop_limit");

    // Invariant failing on entry -> `invariant`.
    let inv_entry = execute(
        &snap,
        &fn_id(&snap, "l1", "bad_entry_invariant"),
        &[u32_val(0)],
        10_000,
    )
    .expect_err("entry invariant failure");
    assert_eq!(inv_entry.code, "invariant");

    // Invariant failing on step -> `invariant`.
    let inv_step = execute(
        &snap,
        &fn_id(&snap, "l1", "bad_step_invariant"),
        &[u32_val(3)],
        10_000,
    )
    .expect_err("step invariant failure");
    assert_eq!(inv_step.code, "invariant");

    // Step budget exhaustion inside loop -> `budget`.
    let budget_err = execute(
        &snap,
        &fn_id(&snap, "l1", "sum_range"),
        &[u32_val(0), u32_val(100)],
        20,
    )
    .expect_err("tiny budget must fault inside loop");
    assert_eq!(budget_err.code, "budget");
}

#[test]
fn verifier_and_smt_honestly_return_unknown_and_error_for_l1() {
    let snap = load_src(L1_FULL_SRC);
    let opts = VerifyOptions {
        solver: SolverOption::BuiltInOnly,
        ..VerifyOptions::default()
    };
    for name in [
        "header_len",
        "sum_window",
        "unwrap_or_zero",
        "passthrough_header",
    ] {
        let id = fn_id(&snap, "l1", name);
        let report = verify_function(&snap, &id, &opts).expect("verify L1 fn");
        assert!(!report.obligations.is_empty(), "{name}");
        for ob in &report.obligations {
            assert_eq!(
                ob.status,
                verent::Status::Unknown,
                "L1 function {name} obligation {} must be UNKNOWN, got {:?}",
                ob.id,
                ob.status
            );
        }
        assert!(
            emit_smt2(&snap, &id, &format!("{id}:safety")).is_err(),
            "emit_smt2 must reject L1 function {name}"
        );
    }
}

#[test]
fn l1_negative_validation_rejects_malformed_types_matches_literals_and_loops() {
    // Array length boundaries: 1 and 256 accepted; 0 and 257 rejected.
    load_src("module m;\ntype One = array<u8, 1>;\ntype Max = array<u8, 256>;\n");
    for (label, src) in [
        ("array_len_0", "module m;\ntype Bad = array<u8, 0>;\n"),
        ("array_len_257", "module m;\ntype Bad = array<u8, 257>;\n"),
        ("empty_record", "module m;\ntype Bad = record {};\n"),
        ("empty_enum", "module m;\ntype Bad = enum {};\n"),
        (
            "dup_record_field",
            "module m;\ntype Bad = record { a: u8, a: u16 };\n",
        ),
        (
            "dup_enum_variant",
            "module m;\ntype Bad = enum { A, A };\n",
        ),
        (
            "non_exhaustive_match",
            "module m;\ntype E = enum { A, B };\nfn f(e: E) -> u8 { return match e { A => 1u8 }; }\n",
        ),
        (
            "duplicate_match_arm",
            "module m;\ntype E = enum { A, B };\nfn f(e: E) -> u8 { return match e { A => 1u8, A => 2u8, B => 3u8 }; }\n",
        ),
        (
            "unknown_match_variant",
            "module m;\ntype E = enum { A, B };\nfn f(e: E) -> u8 { return match e { A => 1u8, B => 2u8, C => 3u8 }; }\n",
        ),
        (
            "unknown_variant_ctor",
            "module m;\ntype E = enum { A };\nfn f() -> E { return E::Z; }\n",
        ),
        (
            "variant_missing_payload",
            "module m;\ntype E = enum { Ok(u8) };\nfn f() -> E { return E::Ok; }\n",
        ),
        (
            "variant_unexpected_payload",
            "module m;\ntype E = enum { Idle };\nfn f() -> E { return E::Idle(1u8); }\n",
        ),
        (
            "variant_wrong_payload_type",
            "module m;\ntype E = enum { Ok(u8) };\nfn f() -> E { return E::Ok(1u16); }\n",
        ),
        (
            "record_missing_field",
            "module m;\ntype R = record { a: u8, b: u8 };\nfn f() -> R { return R { a: 1u8 }; }\n",
        ),
        (
            "record_duplicate_field",
            "module m;\ntype R = record { a: u8 };\nfn f() -> R { return R { a: 1u8, a: 2u8 }; }\n",
        ),
        (
            "record_unknown_field",
            "module m;\ntype R = record { a: u8 };\nfn f() -> R { return R { a: 1u8, z: 2u8 }; }\n",
        ),
        (
            "array_wrong_elem_type",
            "module m;\ntype A = array<u8, 2>;\nfn f() -> A { return [1u8, 2u16]; }\n",
        ),
        (
            "loop_result_in_invariant",
            "module m;\nfn f() -> u32 {\n    for i: u32 in 0u32..4u32 acc s: u32 = 0u32 invariant result <= 10u32 { s + i }\n    return s;\n}\n",
        ),
        (
            "loop_non_bool_invariant",
            "module m;\nfn f() -> u32 {\n    for i: u32 in 0u32..4u32 acc s: u32 = 0u32 invariant s { s + i }\n    return s;\n}\n",
        ),
    ] {
        reject_src(src, label);
    }

    // Program-level invalid L1 TypeDef combinations (`repr != unit`, `bounds.is_some()`, bad schema).
    let base_mod = Module {
        schema: 1,
        id: "m".into(),
        name: "m".into(),
        imports: vec![],
    };
    let rec_l1 = Some(L1Type::Record {
        fields: vec![FieldDef {
            name: "a".into(),
            ty: TypeRef::Primitive(Primitive::U8),
        }],
    });
    for (label, prog) in [
        (
            "l1_with_non_unit_repr",
            Program {
                schema: 4,
                modules: vec![base_mod.clone()],
                types: vec![TypeDef {
                    schema: 4,
                    id: "t".into(),
                    module: "m".into(),
                    name: "R".into(),
                    repr: Primitive::U8,
                    bounds: None,
                    l1: rec_l1.clone(),
                }],
                functions: vec![],
            },
        ),
        (
            "l1_with_bounds",
            Program {
                schema: 4,
                modules: vec![base_mod.clone()],
                types: vec![TypeDef {
                    schema: 4,
                    id: "t".into(),
                    module: "m".into(),
                    name: "R".into(),
                    repr: Primitive::Unit,
                    bounds: Some(Bounds {
                        min: "0".into(),
                        max: "1".into(),
                    }),
                    l1: rec_l1.clone(),
                }],
                functions: vec![],
            },
        ),
        (
            "l1_with_schema_1",
            Program {
                schema: 4,
                modules: vec![base_mod.clone()],
                types: vec![TypeDef {
                    schema: 1,
                    id: "t".into(),
                    module: "m".into(),
                    name: "R".into(),
                    repr: Primitive::Unit,
                    bounds: None,
                    l1: rec_l1.clone(),
                }],
                functions: vec![],
            },
        ),
        (
            "root_schema_3_with_schema_4_type",
            Program {
                schema: 3,
                modules: vec![base_mod],
                types: vec![TypeDef {
                    schema: 4,
                    id: "t".into(),
                    module: "m".into(),
                    name: "R".into(),
                    repr: Primitive::Unit,
                    bounds: None,
                    l1: rec_l1,
                }],
                functions: vec![],
            },
        ),
    ] {
        let bytes = serde_json::to_vec(&prog).unwrap();
        reject_program(prog, label);
        reject_json(&bytes, label);
    }

    // Closed JSON check: `l1` with schema 4 and empty variants rejected.
    let bad_json = json!({
        "schema": 4,
        "modules": [{"schema": 1, "id": "m", "name": "m", "imports": []}],
        "types": [{"schema": 4, "id": "t", "module": "m", "name": "E", "repr": "unit", "l1": {"enum": {"variants": []}}}],
        "functions": []
    });
    reject_json(&serde_json::to_vec(&bad_json).unwrap(), "json_empty_enum");
}

#[test]
fn l1_keywords_require_escaping_legacy_reexports_escaped_and_depth_limit_applies() {
    for kw in [
        "record",
        "array",
        "enum",
        "match",
        "for",
        "in",
        "acc",
        "invariant",
    ] {
        reject_src(&format!("module {kw};"), &format!("{kw}_module"));
        reject_src(
            &format!("module m;\ntype {kw} = u8;"),
            &format!("{kw}_type"),
        );
        reject_src(
            &format!("module m;\nfn {kw}() -> u8 {{ return 0u8; }}"),
            &format!("{kw}_fn"),
        );
        reject_src(
            &format!("module m;\nfn f({kw}: u8) -> u8 {{ return {kw}; }}"),
            &format!("{kw}_param"),
        );
        reject_src(
            &format!("module m;\nfn f() -> u8 {{ let {kw}: u8 = 0u8; return {kw}; }}"),
            &format!("{kw}_let"),
        );

        let escaped = load_src(&format!(
            "module `{kw}`;\ntype T = u8;\nfn f(`{kw}`: T) -> T {{\n    return `{kw}`;\n}}\n"
        ));
        round_trip_snapshot(&escaped, &format!("escaped_{kw}"));

        // Legacy schema-1 records re-export backtick-escaped.
        let legacy = Snapshot::accept(Program {
            schema: 1,
            modules: vec![Module {
                schema: 1,
                id: "m_kw".into(),
                name: kw.into(),
                imports: vec![],
            }],
            types: vec![],
            functions: vec![Function {
                schema: 1,
                id: "f_kw".into(),
                module: "m_kw".into(),
                name: kw.into(),
                params: vec![],
                result: TypeRef::Primitive(Primitive::U8),
                body: vec![Stmt::Return(Expr::Int {
                    ty: Primitive::U8,
                    value: "0".into(),
                })],
                requires: vec![],
                ensures: vec![],
            }],
        })
        .unwrap();
        let (vrn, _) = export_source(&legacy).unwrap();
        assert!(vrn.contains(&format!("module `{kw}`;")), "{vrn}");
        assert!(vrn.contains(&format!("fn `{kw}`()")), "{vrn}");
        round_trip_snapshot(&legacy, &format!("legacy_{kw}"));
    }

    // Depth limit 32 accepted / 33 rejected on nested L1 `match` expressions.
    let make_match_chain = |depth: usize| -> Program {
        let mut m_expr = Expr::Int {
            ty: Primitive::U8,
            value: "0".into(),
        };
        for _ in 1..depth {
            m_expr = Expr::Match {
                scrutinee: Box::new(Expr::Variant {
                    ty: "t_e".into(),
                    variant: "Idle".into(),
                    payload: None,
                }),
                arms: vec![MatchArm {
                    variant: "Idle".into(),
                    binding: None,
                    body: Box::new(m_expr),
                }],
            };
        }
        Program {
            schema: 4,
            modules: vec![Module {
                schema: 1,
                id: "m".into(),
                name: "m".into(),
                imports: vec![],
            }],
            types: vec![TypeDef {
                schema: 4,
                id: "t_e".into(),
                module: "m".into(),
                name: "E".into(),
                repr: Primitive::Unit,
                bounds: None,
                l1: Some(L1Type::Enum {
                    variants: vec![VariantDef {
                        name: "Idle".into(),
                        payload: None,
                    }],
                }),
            }],
            functions: vec![Function {
                schema: 4,
                id: "f".into(),
                module: "m".into(),
                name: "f".into(),
                params: vec![],
                result: TypeRef::Primitive(Primitive::U8),
                body: vec![Stmt::Return(m_expr)],
                requires: vec![],
                ensures: vec![],
            }],
        }
    };

    Snapshot::accept(make_match_chain(32)).expect("match depth 32 accepted");
    let diag = reject_program(make_match_chain(33), "match_depth_33");
    assert_eq!(diag.code, "resource_limit");

    // Also test depth limit 33 inside `for_range` invariant.
    let mut deep_inv = Pred::Bool(true);
    for _ in 1..33 {
        deep_inv = Pred::Not(Box::new(deep_inv));
    }
    let loop_prog = Program {
        schema: 4,
        modules: vec![Module {
            schema: 1,
            id: "m".into(),
            name: "m".into(),
            imports: vec![],
        }],
        types: vec![],
        functions: vec![Function {
            schema: 4,
            id: "f".into(),
            module: "m".into(),
            name: "f".into(),
            params: vec![],
            result: TypeRef::Primitive(Primitive::U32),
            body: vec![
                Stmt::ForRange {
                    index: Binding {
                        id: "i".into(),
                        name: "i".into(),
                        ty: TypeRef::Primitive(Primitive::U32),
                    },
                    start: Expr::Int {
                        ty: Primitive::U32,
                        value: "0".into(),
                    },
                    end: Expr::Int {
                        ty: Primitive::U32,
                        value: "1".into(),
                    },
                    acc: Binding {
                        id: "s".into(),
                        name: "s".into(),
                        ty: TypeRef::Primitive(Primitive::U32),
                    },
                    init: Expr::Int {
                        ty: Primitive::U32,
                        value: "0".into(),
                    },
                    invariant: Some(deep_inv),
                    step: Expr::Read("s".into()),
                },
                Stmt::Return(Expr::Read("s".into())),
            ],
            requires: vec![],
            ensures: vec![],
        }],
    };
    let loop_diag = reject_program(loop_prog, "loop_invariant_depth_33");
    assert_eq!(loop_diag.code, "resource_limit");

    // Verify RecordLit import-free struct check too (unused FieldInit guard).
    let rec_prog = Program {
        schema: 4,
        modules: vec![Module {
            schema: 1,
            id: "m".into(),
            name: "m".into(),
            imports: vec![],
        }],
        types: vec![TypeDef {
            schema: 4,
            id: "t_r".into(),
            module: "m".into(),
            name: "R".into(),
            repr: Primitive::Unit,
            bounds: None,
            l1: Some(L1Type::Record {
                fields: vec![FieldDef {
                    name: "x".into(),
                    ty: TypeRef::Primitive(Primitive::U8),
                }],
            }),
        }],
        functions: vec![Function {
            schema: 4,
            id: "f".into(),
            module: "m".into(),
            name: "f".into(),
            params: vec![],
            result: TypeRef::Named("t_r".into()),
            body: vec![Stmt::Return(Expr::RecordLit {
                ty: "t_r".into(),
                fields: vec![FieldInit {
                    field: "x".into(),
                    value: Expr::Int {
                        ty: Primitive::U8,
                        value: "1".into(),
                    },
                }],
            })],
            requires: vec![],
            ensures: vec![],
        }],
    };
    let rec_snap = Snapshot::accept(rec_prog).expect("valid RecordLit");
    round_trip_snapshot(&rec_snap, "record_lit_direct");
}
