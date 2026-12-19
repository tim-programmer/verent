//! Independent M3 evaluator tests. Expectations derive from §§7 and 11 and W1/W2.
#[allow(dead_code)]
mod support;

use serde_json::Value as Json;
use std::fs;
use std::path::Path;
use support::{binary, call, function, int, module, named, primitive};
use verent::{
    execute, export_source, import_source, Bounds, Execution, Fault, Op, Primitive, Program,
    Snapshot, Stmt, TypeDef, Value,
};

fn source(text: &str) -> Snapshot {
    import_source(text, None).expect("valid execution fixture")
}

fn example(name: &str) -> Snapshot {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name);
    source(&fs::read_to_string(path).expect("checked-in workload source"))
}

fn id<'a>(snapshot: &'a Snapshot, module: &str, name: &str) -> &'a str {
    snapshot.resolve(module, name).expect("function ID")
}

fn integer(ty: Primitive, value: i128) -> Value {
    Value::Int { ty, value }
}

fn eval(snapshot: &Snapshot, function: &str, args: &[Value], budget: u64) -> Execution {
    execute(snapshot, function, args, budget).expect("successful execution")
}

fn fault(snapshot: &Snapshot, function: &str, args: &[Value], budget: u64, code: &str) -> Fault {
    let fault = execute(snapshot, function, args, budget).expect_err("expected execution fault");
    assert_eq!(fault.code, code, "unexpected fault: {fault:?}");
    assert!(!fault.message.is_empty());
    assert!(fault.steps <= budget.min(1_000_000));
    fault
}

fn result(snapshot: &Snapshot, name: &str, args: &[Value], value: Value, steps: u64) {
    let actual = eval(snapshot, id(snapshot, "m", name), args, steps);
    assert_eq!(actual.value, value);
    assert_eq!(actual.steps, steps);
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

#[test]
fn w1_actual_adc_example_meets_every_public_oracle_case() {
    let snapshot = example("adc.vrn");
    let function = id(&snapshot, "metrology", "adc_to_mv");
    let before = snapshot.canonical_json();
    let mut results = Vec::new();
    for sample in 0i128..=4095 {
        let actual = eval(&snapshot, function, &[integer(Primitive::U16, sample)], 8);
        let Value::Int {
            ty: Primitive::U32,
            value,
        } = actual.value
        else {
            panic!("ADC must yield u32");
        };
        assert!((0..=3300).contains(&value), "sample {sample}");
        // Independent oracle using integer inequalities, no division.
        assert!(4095 * value <= 3300 * sample);
        assert!(3300 * sample < 4095 * (value + 1));
        assert_eq!(actual.steps, 8);
        results.push(value);
    }
    assert_eq!(results.len(), 4096);
    assert_eq!(results[0], 0);
    assert_eq!(results[4095], 3300);
    let mut adjacent_pairs = 0usize;
    for pair in results.windows(2) {
        assert!(pair[0] <= pair[1], "monotonicity violated: {pair:?}");
        adjacent_pairs += 1;
    }
    assert_eq!(adjacent_pairs, 4095);
    let oracle: Json = serde_json::from_str(include_str!("../benchmarks/w1_adc.json")).unwrap();
    for pair in oracle["oracle"]["examples"].as_array().unwrap() {
        let sample = pair[0].as_u64().unwrap() as usize;
        assert_eq!(results[sample], i128::from(pair[1].as_u64().unwrap()));
    }
    for invalid in [4096, 4097, 65535] {
        let actual = fault(
            &snapshot,
            function,
            &[integer(Primitive::U16, invalid)],
            8,
            "refinement",
        );
        assert_eq!(actual.steps, 1);
        assert_eq!(actual.function, function);
    }
    for invalid in [-1, 65536, i128::MAX, i128::MIN] {
        fault(
            &snapshot,
            function,
            &[integer(Primitive::U16, invalid)],
            8,
            "invalid_value",
        );
    }
    for wrong in [integer(Primitive::U32, 0), Value::Bool(false), Value::Unit] {
        let actual = fault(&snapshot, function, &[wrong], 8, "type_mismatch");
        assert_eq!(actual.steps, 1);
        assert_eq!(actual.function, function);
    }
    assert_eq!(snapshot.canonical_json(), before);
    // Export through the actual projection and replay a boundary after restore.
    let (text, manifest) = export_source(&snapshot).unwrap();
    let restored = import_source(&text, Some(&manifest)).unwrap();
    assert_eq!(restored.canonical_json(), before);
    assert_eq!(
        eval(&restored, function, &[integer(Primitive::U16, 4095)], 8).value,
        integer(Primitive::U32, 3300)
    );
}

#[test]
fn w2_actual_counter_example_meets_both_policies_at_every_input() {
    let oracle: Json = serde_json::from_str(include_str!("../benchmarks/w2_counter.json")).unwrap();
    let module_name = oracle["module"].as_str().unwrap();
    let min = i128::from(oracle["input"]["min"].as_u64().unwrap());
    let max = i128::from(oracle["input"]["max"].as_u64().unwrap());
    assert_eq!((min, max), (0, 255));
    let snapshot = example("counter.vrn");
    for name in ["next_saturating", "next_wrapping"] {
        let function = id(&snapshot, module_name, name);
        let mut results = Vec::new();
        for input in min..=max {
            let expected = if name == "next_saturating" {
                (input + 1).min(max)
            } else {
                (input + 1) % (max + 1)
            };
            let actual = eval(
                &snapshot,
                function,
                &[integer(Primitive::U8, input)],
                100_000,
            );
            assert_eq!(
                actual.value,
                integer(Primitive::U8, expected),
                "{name}({input})"
            );
            // Independently derived from §11.2:
            // - 255 path: entry(1) + return(1) + if(1) + eq(1) + read(1) + 255(1) + then_lit(1) = 7
            // - non-255 path: entry(1) + return(1) + if(1) + eq(1) + read(1) + 255(1) + add(1) + read(1) + 1(1) = 9
            let expected_steps = if input == 255 { 7 } else { 9 };
            assert_eq!(actual.steps, expected_steps, "{name}({input}) steps");
            results.push(actual.value);
        }
        assert_eq!(results.len(), 256);
        assert_eq!(results[0], integer(Primitive::U8, 1));
        assert_eq!(results[254], integer(Primitive::U8, 255));
        assert_eq!(
            results[255],
            integer(
                Primitive::U8,
                if name == "next_saturating" { 255 } else { 0 }
            )
        );
        for invalid in [-1, 256, i128::MIN, i128::MAX] {
            fault(
                &snapshot,
                function,
                &[integer(Primitive::U8, invalid)],
                100_000,
                "invalid_value",
            );
        }
        for wrong in [integer(Primitive::U16, 0), Value::Bool(false), Value::Unit] {
            fault(&snapshot, function, &[wrong], 100_000, "type_mismatch");
        }
    }
    let ordinary = source("module m; fn inc(x:u8)->u8 { return x+1; }");
    let overflow_code = oracle["oracle"]["ordinary_add_at_max"].as_str().unwrap();
    let ordinary_fault = fault(
        &ordinary,
        id(&ordinary, "m", "inc"),
        &[integer(Primitive::U8, 255)],
        5,
        overflow_code,
    );
    assert_eq!(ordinary_fault.steps, 5);
    let (text, manifest) = export_source(&snapshot).unwrap();
    let restored = import_source(&text, Some(&manifest)).unwrap();
    assert_eq!(restored.canonical_json(), snapshot.canonical_json());
    assert_eq!(restored.hash(), snapshot.hash());
}

fn arithmetic_module() -> Snapshot {
    let mut text = String::from("module m;\n");
    for (tag, _, _, _) in INTEGER_TYPES {
        for (name, op, result) in [
            ("add", "+", tag),
            ("sub", "-", tag),
            ("mul", "*", tag),
            ("div", "/", tag),
            ("eq", "==", "bool"),
            ("lt", "<", "bool"),
        ] {
            text.push_str(&format!(
                "fn {name}_{tag}(a:{tag},b:{tag})->{result} {{ return a{op}b; }}\n"
            ));
        }
    }
    source(&text)
}

// Compute mathematical arithmetic in the much wider carrier. For positive
// u64 products use u128, which can represent the full product before testing
// the primitive range. This is independent of evaluator host overflow handling.
fn arithmetic_oracle(
    op: &str,
    a: i128,
    b: i128,
    min: i128,
    max: i128,
) -> Result<i128, &'static str> {
    let mathematical = match op {
        "add" => a + b,
        "sub" => a - b,
        "mul" if min == 0 => {
            let wide = (a as u128) * (b as u128);
            if wide > max as u128 {
                return Err("overflow");
            }
            wide as i128
        }
        "mul" => a * b,
        "div" if b == 0 => return Err("division_by_zero"),
        "div" => {
            // Positive magnitude division followed by sign restoration
            // distinguishes truncation toward zero from floor division.
            let magnitude = a.abs() / b.abs();
            if (a < 0) != (b < 0) {
                -magnitude
            } else {
                magnitude
            }
        }
        _ => unreachable!(),
    };
    if (min..=max).contains(&mathematical) {
        Ok(mathematical)
    } else {
        Err("overflow")
    }
}

fn check_arithmetic_case(
    snapshot: &Snapshot,
    function: &str,
    name: &str,
    ty: Primitive,
    a: i128,
    b: i128,
    expected: Result<Value, &str>,
) {
    let args = [integer(ty, a), integer(ty, b)];
    match (expected, execute(snapshot, function, &args, 5)) {
        (Ok(expected), Ok(actual)) => {
            assert_eq!(actual.value, expected, "{name} {a} {b}");
            assert_eq!(actual.steps, 5);
        }
        (Err(expected), Err(actual)) => {
            assert_eq!(actual.code, expected, "{name} {a} {b}");
            assert_eq!(actual.function, function);
            assert_eq!(actual.steps, 5);
        }
        (expected, actual) => panic!("{name} {a} {b}: expected {expected:?}, got {actual:?}"),
    }
}

#[test]
fn integer_arithmetic_and_comparison_boundary_matrix_all_widths() {
    let snapshot = arithmetic_module();
    for (tag, ty, bits, signed) in INTEGER_TYPES {
        let (min, max) = limits(bits, signed);
        let mut values = vec![
            min,
            min + 1,
            min + 2,
            -3,
            -2,
            -1,
            0,
            1,
            2,
            3,
            max / 2,
            max - 2,
            max - 1,
            max,
        ];
        values.retain(|v| (min..=max).contains(v));
        values.sort_unstable();
        values.dedup();
        for op in ["add", "sub", "mul", "div", "eq", "lt"] {
            let name = format!("{op}_{tag}");
            let function = id(&snapshot, "m", &name);
            for &a in &values {
                for &b in &values {
                    let expected = match op {
                        "eq" => Ok(Value::Bool(a == b)),
                        "lt" => Ok(Value::Bool(a < b)),
                        _ => arithmetic_oracle(op, a, b, min, max).map(|v| integer(ty, v)),
                    };
                    check_arithmetic_case(&snapshot, function, &name, ty, a, b, expected);
                }
            }
        }
    }
}

#[test]
fn exhaustive_eight_bit_arithmetic_and_comparison() {
    let snapshot = arithmetic_module();
    // Both full 256 x 256 Cartesian domains, all six numeric operations.
    for (tag, ty, min, max) in [
        ("u8", Primitive::U8, 0i128, 255i128),
        ("i8", Primitive::I8, -128i128, 127i128),
    ] {
        for op in ["add", "sub", "mul", "div", "eq", "lt"] {
            let name = format!("{op}_{tag}");
            let function = id(&snapshot, "m", &name);
            for a in min..=max {
                for b in min..=max {
                    let expected = match op {
                        "eq" => Ok(Value::Bool(a == b)),
                        "lt" => Ok(Value::Bool(a < b)),
                        _ => arithmetic_oracle(op, a, b, min, max).map(|v| integer(ty, v)),
                    };
                    check_arithmetic_case(&snapshot, function, &name, ty, a, b, expected);
                }
            }
        }
    }
}

#[test]
fn primitive_tag_external_input_and_entry_fault_precedence() {
    let snapshot = source("module m; fn f(x:u8)->u8 { return x; } fn b(x:bool)->bool { return x; } fn u(x:unit)->unit { return x; }");
    let f = id(&snapshot, "m", "f");
    assert_eq!(
        fault(&snapshot, "absent", &[], 0, "unknown_function").steps,
        0
    );
    assert_eq!(
        fault(&snapshot, "absent", &[], 100, "unknown_function").function,
        "absent"
    );
    assert_eq!(fault(&snapshot, f, &[], 0, "budget").steps, 0);
    assert_eq!(fault(&snapshot, f, &[], 1, "arity").steps, 1);
    assert_eq!(
        fault(
            &snapshot,
            f,
            &[integer(Primitive::U8, 0), integer(Primitive::U8, 1)],
            1,
            "arity"
        )
        .steps,
        1
    );
    for v in [
        integer(Primitive::U8, -1),
        integer(Primitive::U8, 256),
        integer(Primitive::Bool, 0),
        integer(Primitive::Unit, 0),
    ] {
        assert_eq!(fault(&snapshot, f, &[v], 1, "invalid_value").steps, 1);
    }
    for v in [integer(Primitive::U16, 0), Value::Bool(false), Value::Unit] {
        assert_eq!(fault(&snapshot, f, &[v], 1, "type_mismatch").steps, 1);
    }
    result(
        &snapshot,
        "f",
        &[integer(Primitive::U8, 255)],
        integer(Primitive::U8, 255),
        3,
    );
    result(&snapshot, "b", &[Value::Bool(true)], Value::Bool(true), 3);
    result(&snapshot, "u", &[Value::Unit], Value::Unit, 3);
    fault(
        &snapshot,
        id(&snapshot, "m", "u"),
        &[Value::Bool(true)],
        10,
        "type_mismatch",
    );
    fault(
        &snapshot,
        id(&snapshot, "m", "b"),
        &[Value::Unit],
        10,
        "type_mismatch",
    );
}

#[test]
fn boolean_and_unit_operators_and_lazy_evaluation() {
    let snapshot = source(
        "
        module m;
        fn and(a:bool,b:bool)->bool { return a&&b; }
        fn or(a:bool,b:bool)->bool { return a||b; }
        fn equal(a:bool,b:bool)->bool { return a==b; }
        fn unit_eq(a:unit,b:unit)->bool { return a==b; }
        fn skip_and()->bool { return false && ((1u8/0)==0); }
        fn skip_or()->bool { return true || ((1u8/0)==0); }
        fn visit_and()->bool { return true && ((1u8/0)==0); }
        fn visit_or()->bool { return false || ((1u8/0)==0); }
    ",
    );
    for a in [false, true] {
        for b in [false, true] {
            let args = [Value::Bool(a), Value::Bool(b)];
            result(
                &snapshot,
                "and",
                &args,
                Value::Bool(a && b),
                if a { 5 } else { 4 },
            );
            result(
                &snapshot,
                "or",
                &args,
                Value::Bool(a || b),
                if a { 4 } else { 5 },
            );
            result(&snapshot, "equal", &args, Value::Bool(a == b), 5);
        }
    }
    result(
        &snapshot,
        "unit_eq",
        &[Value::Unit, Value::Unit],
        Value::Bool(true),
        5,
    );
    result(&snapshot, "skip_and", &[], Value::Bool(false), 4);
    result(&snapshot, "skip_or", &[], Value::Bool(true), 4);
    for name in ["visit_and", "visit_or"] {
        let failure = fault(
            &snapshot,
            id(&snapshot, "m", name),
            &[],
            100,
            "division_by_zero",
        );
        assert_eq!(failure.steps, 8);
    }
}

#[test]
fn conditionals_evaluate_only_selected_branch_and_preserve_costs() {
    let snapshot = source(
        "
        module m;
        fn choose(flag:bool)->u8 { return if flag { 7 } else { 255u8+1 }; }
        fn other(flag:bool)->u8 { return if flag { 255u8+1 } else { 8 }; }
        fn condition_fault()->u8 { return if (1u8/0)==0 { 1 } else { 2 }; }
        fn unit_if(flag:bool)->unit { return if flag { () } else { () }; }
        fn nested(flag:bool)->i16 { return 1 + if flag { -3 } else { 4i16 }; }
    ",
    );
    result(
        &snapshot,
        "choose",
        &[Value::Bool(true)],
        integer(Primitive::U8, 7),
        5,
    );
    result(
        &snapshot,
        "other",
        &[Value::Bool(false)],
        integer(Primitive::U8, 8),
        5,
    );
    for (name, flag) in [("choose", false), ("other", true)] {
        let failed = fault(
            &snapshot,
            id(&snapshot, "m", name),
            &[Value::Bool(flag)],
            7,
            "overflow",
        );
        assert_eq!(failed.steps, 7);
    }
    let failed = fault(
        &snapshot,
        id(&snapshot, "m", "condition_fault"),
        &[],
        100,
        "division_by_zero",
    );
    assert_eq!(failed.steps, 7);
    for flag in [false, true] {
        result(&snapshot, "unit_if", &[Value::Bool(flag)], Value::Unit, 5);
        result(
            &snapshot,
            "nested",
            &[Value::Bool(flag)],
            integer(Primitive::I16, if flag { -2 } else { 5 }),
            7,
        );
    }
}

#[test]
fn faults_follow_left_to_right_and_callee_parameter_checks_follow_all_args() {
    let snapshot = source(
        "
        module m;
        type Range=u8 where 1<=value<=5;
        fn left_div()->u8 { return (1u8/0)+(255u8+1); }
        fn left_overflow()->u8 { return (255u8+1)+(1u8/0); }
        fn target(a:Range,b:u8)->u8 { return a+b; }
        fn args_left()->u8 { return target(1u8/0,255u8+1); }
        fn args_right()->u8 { return target(0,1u8/0); }
        fn arg_bounds()->u8 { return target(0,2); }
        fn target_fault(a:u8)->u8 { return a/0; }
        fn caller()->u8 { return target_fault(1); }
    ",
    );
    for (name, code, steps) in [
        ("left_div", "division_by_zero", 6),
        ("left_overflow", "overflow", 6),
        ("args_left", "division_by_zero", 6),
        ("args_right", "division_by_zero", 7),
    ] {
        let f = id(&snapshot, "m", name);
        let failure = fault(&snapshot, f, &[], 100, code);
        assert_eq!(failure.steps, steps);
        assert_eq!(failure.function, f);
    }
    let bad_arg = fault(
        &snapshot,
        id(&snapshot, "m", "arg_bounds"),
        &[],
        100,
        "refinement",
    );
    assert_eq!(bad_arg.function, id(&snapshot, "m", "target"));
    assert_eq!(bad_arg.steps, 6);
    let nested = fault(
        &snapshot,
        id(&snapshot, "m", "caller"),
        &[],
        100,
        "division_by_zero",
    );
    assert_eq!(nested.function, id(&snapshot, "m", "target_fault"));
    assert_eq!(nested.steps, 9);
}

#[test]
fn refinement_checks_on_external_and_internal_params_lets_and_returns() {
    let snapshot = source(
        "
        module m;
        type Outer=i16 where -10<=value<=20;
        type Inner=i16 where -2<=value<=2;
        fn identity(x:Outer)->Outer { return x; }
        fn narrow(x:Outer)->Inner { return x; }
        fn let_check(x:i16)->i16 { let a:Inner=x; return 9; }
        fn increment(x:Inner)->Inner { return x+1; }
        fn target(x:Inner)->i16 { return x; }
        fn internal(x:i16)->i16 { return target(x); }
        fn fault_before_refine()->i16 { let a:Inner=1i16/0; return 0; }
        fn constant_bad()->Inner { return 3i16; }
        fn constant_good()->Inner { return -2i16; }
    ",
    );
    for x in -11..=21 {
        let args = [integer(Primitive::I16, x)];
        let f = id(&snapshot, "m", "identity");
        if (-10..=20).contains(&x) {
            assert_eq!(eval(&snapshot, f, &args, 3).value, args[0]);
        } else {
            assert_eq!(fault(&snapshot, f, &args, 3, "refinement").steps, 1);
        }
        let f = id(&snapshot, "m", "narrow");
        if (-2..=2).contains(&x) {
            assert_eq!(eval(&snapshot, f, &args, 3).value, args[0]);
        } else {
            assert_eq!(
                fault(&snapshot, f, &args, 3, "refinement").steps,
                if (-10..=20).contains(&x) { 3 } else { 1 }
            );
        }
        let f = id(&snapshot, "m", "let_check");
        if (-2..=2).contains(&x) {
            assert_eq!(
                eval(&snapshot, f, &args, 5).value,
                integer(Primitive::I16, 9)
            );
        } else {
            assert_eq!(fault(&snapshot, f, &args, 5, "refinement").steps, 3);
        }
        let f = id(&snapshot, "m", "internal");
        if (-2..=2).contains(&x) {
            assert_eq!(eval(&snapshot, f, &args, 7).value, args[0]);
        } else {
            let actual = fault(&snapshot, f, &args, 7, "refinement");
            assert_eq!(actual.function, id(&snapshot, "m", "target"));
            assert_eq!(actual.steps, 5);
        }
    }
    result(
        &snapshot,
        "increment",
        &[integer(Primitive::I16, 1)],
        integer(Primitive::I16, 2),
        5,
    );
    assert_eq!(
        fault(
            &snapshot,
            id(&snapshot, "m", "increment"),
            &[integer(Primitive::I16, 2)],
            5,
            "refinement"
        )
        .steps,
        5
    );
    assert_eq!(
        fault(
            &snapshot,
            id(&snapshot, "m", "fault_before_refine"),
            &[],
            100,
            "division_by_zero"
        )
        .steps,
        5
    );
    assert_eq!(
        fault(
            &snapshot,
            id(&snapshot, "m", "constant_bad"),
            &[],
            3,
            "refinement"
        )
        .steps,
        3
    );
    result(
        &snapshot,
        "constant_good",
        &[],
        integer(Primitive::I16, -2),
        3,
    );
}

fn binary_call_dag(levels: usize) -> Snapshot {
    let mut functions = Vec::with_capacity(levels + 1);
    functions.push(function(
        "f_0",
        "m",
        "f0",
        vec![],
        primitive(Primitive::U8),
        vec![Stmt::Return(int(Primitive::U8, "0"))],
    ));
    for level in 1..=levels {
        let prev = format!("f_{}", level - 1);
        functions.push(function(
            &format!("f_{level}"),
            "m",
            &format!("f{level}"),
            vec![],
            primitive(Primitive::U8),
            vec![Stmt::Return(binary(
                Op::Add,
                call(&prev, vec![]),
                call(&prev, vec![]),
            ))],
        ));
    }
    Snapshot::accept(Program {
        schema: 1,
        modules: vec![module("m", "m", &[])],
        types: vec![],
        functions,
    })
    .expect("valid binary call DAG")
}

fn linear_call_chain(depth: usize, refined_leaf_param: bool) -> Snapshot {
    let mut types = Vec::new();
    let mut functions = Vec::with_capacity(depth);
    let mut schema = 1;
    for level in 0..depth {
        let fid = format!("c_{level}");
        let name = format!("c{level}");
        if level + 1 == depth {
            let params = if refined_leaf_param {
                schema = 2;
                types.push(TypeDef {
                    schema: 2,
                    id: "t_range".into(),
                    module: "m".into(),
                    name: "Range".into(),
                    repr: Primitive::U8,
                    bounds: Some(Bounds {
                        min: "10".into(),
                        max: "20".into(),
                    }),
                    l1: None,
                });
                vec![support::binding("p_x", "x", named("t_range"))]
            } else {
                vec![]
            };
            functions.push(function(
                &fid,
                "m",
                &name,
                params,
                primitive(Primitive::U8),
                vec![Stmt::Return(int(Primitive::U8, "42"))],
            ));
        } else {
            let callee = format!("c_{}", level + 1);
            let args = if refined_leaf_param && level + 2 == depth {
                vec![int(Primitive::U8, "0")]
            } else {
                vec![]
            };
            functions.push(function(
                &fid,
                "m",
                &name,
                vec![],
                primitive(Primitive::U8),
                vec![Stmt::Return(call(&callee, args))],
            ));
        }
    }
    Snapshot::accept(Program {
        schema,
        modules: vec![module("m", "m", &[])],
        types,
        functions,
    })
    .expect("valid linear call chain")
}

#[test]
fn widen_and_convert_boundary_matrix_and_exhaustive_eight_bit() {
    let mut text = String::from("module m;\n");
    for (src_tag, _, src_bits, src_signed) in INTEGER_TYPES {
        let (src_min, src_max) = limits(src_bits, src_signed);
        for (dst_tag, _, dst_bits, dst_signed) in INTEGER_TYPES {
            let (dst_min, dst_max) = limits(dst_bits, dst_signed);
            text.push_str(&format!(
                "fn convert_{src_tag}_{dst_tag}(x:{src_tag})->{dst_tag} {{ return convert<{dst_tag}>(x); }}\n"
            ));
            // Per §11.1 / D019 (A7), domain containment is inclusive, so identity
            // widenings `widen<T>(x: T)` are accepted alongside strictly wider pairs.
            if src_min >= dst_min && src_max <= dst_max {
                text.push_str(&format!(
                    "fn widen_{src_tag}_{dst_tag}(x:{src_tag})->{dst_tag} {{ return widen<{dst_tag}>(x); }}\n"
                ));
            }
        }
    }
    text.push_str(
        "
        type Small = u8 where 10 <= value <= 20;
        type Narrow = u16 where value <= 100;
        fn convert_to_small(x:u16)->Small { return convert<u8>(x); }
        fn convert_let_small(x:u16)->u8 { let s:Small = convert<u8>(x); return 15u8; }
        fn widen_to_narrow(x:u8)->Narrow { return widen<u16>(x); }
    ",
    );
    let snapshot = source(&text);

    for (src_tag, src_ty, src_bits, src_signed) in INTEGER_TYPES {
        let (src_min, src_max) = limits(src_bits, src_signed);
        for (dst_tag, dst_ty, dst_bits, dst_signed) in INTEGER_TYPES {
            let (dst_min, dst_max) = limits(dst_bits, dst_signed);
            let mut values = vec![
                src_min,
                src_min.saturating_add(1),
                -1,
                0,
                1,
                src_max.saturating_sub(1),
                src_max,
                dst_min.saturating_sub(1),
                dst_min,
                dst_max,
                dst_max.saturating_add(1),
            ];
            values.retain(|v| (src_min..=src_max).contains(v));
            values.sort_unstable();
            values.dedup();
            let conv_id = id(&snapshot, "m", &format!("convert_{src_tag}_{dst_tag}"));
            for &x in &values {
                if (dst_min..=dst_max).contains(&x) {
                    let actual = eval(&snapshot, conv_id, &[integer(src_ty, x)], 4);
                    assert_eq!(actual.value, integer(dst_ty, x));
                    assert_eq!(actual.steps, 4);
                } else {
                    let failure = fault(&snapshot, conv_id, &[integer(src_ty, x)], 4, "conversion");
                    assert_eq!(failure.function, conv_id);
                    assert_eq!(failure.steps, 4);
                }
            }
            if src_min >= dst_min && src_max <= dst_max {
                let widen_id = id(&snapshot, "m", &format!("widen_{src_tag}_{dst_tag}"));
                for &x in &values {
                    let actual = eval(&snapshot, widen_id, &[integer(src_ty, x)], 4);
                    assert_eq!(actual.value, integer(dst_ty, x));
                    assert_eq!(actual.steps, 4);
                }
            }
        }
    }

    // Exhaustive 8-bit conversions into selected targets.
    for (src_tag, src_ty, src_min, src_max) in [
        ("u8", Primitive::U8, 0i128, 255i128),
        ("i8", Primitive::I8, -128i128, 127i128),
    ] {
        for (dst_tag, dst_ty, dst_min, dst_max) in [
            ("u8", Primitive::U8, 0i128, 255i128),
            ("i8", Primitive::I8, -128i128, 127i128),
            ("u16", Primitive::U16, 0i128, 65_535i128),
            ("u64", Primitive::U64, 0i128, i128::from(u64::MAX)),
        ] {
            let conv_id = id(&snapshot, "m", &format!("convert_{src_tag}_{dst_tag}"));
            for x in src_min..=src_max {
                if (dst_min..=dst_max).contains(&x) {
                    assert_eq!(
                        eval(&snapshot, conv_id, &[integer(src_ty, x)], 4).value,
                        integer(dst_ty, x)
                    );
                } else {
                    assert_eq!(
                        fault(&snapshot, conv_id, &[integer(src_ty, x)], 4, "conversion").steps,
                        4
                    );
                }
            }
        }
    }

    // Conversion vs refinement boundary ordering.
    let conv_small = id(&snapshot, "m", "convert_to_small");
    assert_eq!(
        fault(
            &snapshot,
            conv_small,
            &[integer(Primitive::U16, 256)],
            4,
            "conversion"
        )
        .steps,
        4
    );
    assert_eq!(
        fault(
            &snapshot,
            conv_small,
            &[integer(Primitive::U16, 5)],
            4,
            "refinement"
        )
        .steps,
        4
    );
    result(
        &snapshot,
        "convert_to_small",
        &[integer(Primitive::U16, 15)],
        integer(Primitive::U8, 15),
        4,
    );
    let conv_let = id(&snapshot, "m", "convert_let_small");
    assert_eq!(
        fault(
            &snapshot,
            conv_let,
            &[integer(Primitive::U16, 256)],
            6,
            "conversion"
        )
        .steps,
        4
    );
    assert_eq!(
        fault(
            &snapshot,
            conv_let,
            &[integer(Primitive::U16, 5)],
            6,
            "refinement"
        )
        .steps,
        4
    );
    result(
        &snapshot,
        "convert_let_small",
        &[integer(Primitive::U16, 15)],
        integer(Primitive::U8, 15),
        6,
    );
    let widen_narrow = id(&snapshot, "m", "widen_to_narrow");
    assert_eq!(
        fault(
            &snapshot,
            widen_narrow,
            &[integer(Primitive::U8, 101)],
            4,
            "refinement"
        )
        .steps,
        4
    );
    result(
        &snapshot,
        "widen_to_narrow",
        &[integer(Primitive::U8, 100)],
        integer(Primitive::U16, 100),
        4,
    );

    // Invalid non-widening widenings and non-integer targets/operands fail validation.
    for invalid in [
        "module m; fn f(x:u8)->i8 { return widen<i8>(x); }",
        "module m; fn f(x:i8)->u8 { return widen<u8>(x); }",
        "module m; fn f(x:i8)->u64 { return widen<u64>(x); }",
        "module m; fn f(x:u64)->i64 { return widen<i64>(x); }",
        "module m; fn f(x:u16)->u8 { return widen<u8>(x); }",
        "module m; fn f(x:u32)->i32 { return widen<i32>(x); }",
        "module m; fn f(x:i64)->u64 { return widen<u64>(x); }",
        "module m; fn f(x:i32)->u32 { return widen<u32>(x); }",
        "module m; fn f(x:u8)->bool { return widen<bool>(x); }",
        "module m; fn f(x:u8)->unit { return convert<unit>(x); }",
        "module m; fn f(x:bool)->u32 { return widen<u32>(x); }",
    ] {
        assert!(
            import_source(invalid, None).is_err(),
            "unexpectedly accepted: {invalid}"
        );
    }
}

#[test]
fn precise_budgets_across_calls_lets_branches_and_global_cap() {
    let snapshot = source(
        "
        module m;
        fn callee()->u8 { return 1u8; }
        fn caller()->u8 { return callee(); }
        fn with_let()->u8 { let x:u8 = 1u8; return x; }
        fn branch(flag:bool)->u8 { return if flag { 7 } else { 8 }; }
        fn short_and(a:bool,b:bool)->bool { return a && b; }
        fn do_widen(x:u8)->u16 { return widen<u16>(x); }
        fn do_convert(x:u16)->u8 { return convert<u8>(x); }
    ",
    );
    let caller = id(&snapshot, "m", "caller");
    let callee = id(&snapshot, "m", "callee");
    for budget in 0..6 {
        let failure = fault(&snapshot, caller, &[], budget, "budget");
        assert_eq!(failure.steps, budget);
        // Entry failure for `callee` at step 3 names the attempted callee.
        let expected_fn = if budget < 3 { caller } else { callee };
        assert_eq!(failure.function, expected_fn, "budget {budget}");
    }
    let ok = eval(&snapshot, caller, &[], 6);
    assert_eq!(ok.value, integer(Primitive::U8, 1));
    assert_eq!(ok.steps, 6);

    for (name, args, exact, expected) in [
        ("with_let", vec![], 5, integer(Primitive::U8, 1)),
        (
            "branch",
            vec![Value::Bool(true)],
            5,
            integer(Primitive::U8, 7),
        ),
        (
            "branch",
            vec![Value::Bool(false)],
            5,
            integer(Primitive::U8, 8),
        ),
        (
            "short_and",
            vec![Value::Bool(false), Value::Bool(true)],
            4,
            Value::Bool(false),
        ),
        (
            "short_and",
            vec![Value::Bool(true), Value::Bool(false)],
            5,
            Value::Bool(false),
        ),
        (
            "do_widen",
            vec![integer(Primitive::U8, 9)],
            4,
            integer(Primitive::U16, 9),
        ),
        (
            "do_convert",
            vec![integer(Primitive::U16, 9)],
            4,
            integer(Primitive::U8, 9),
        ),
    ] {
        let fid = id(&snapshot, "m", name);
        for budget in 0..exact {
            let failure = fault(&snapshot, fid, &args, budget, "budget");
            assert_eq!(failure.steps, budget, "{name} budget {budget}");
            assert_eq!(failure.function, fid);
        }
        result(&snapshot, name, &args, expected, exact);
    }

    // Closed-form step count for binary DAG f_k() = f_{k-1}() + f_{k-1}(): 8 * 2^k - 5.
    let dag = binary_call_dag(17);
    for k in 0..=4 {
        let expected_steps = 8 * (1u64 << k) - 5;
        let fid = format!("f_{k}");
        let ok = eval(&dag, &fid, &[], expected_steps);
        assert_eq!(ok.value, integer(Primitive::U8, 0));
        assert_eq!(ok.steps, expected_steps);
        assert_eq!(
            fault(&dag, &fid, &[], expected_steps - 1, "budget").steps,
            expected_steps - 1
        );
    }
    let steps_16 = 8 * (1u64 << 16) - 5; // 524,283
    assert_eq!(eval(&dag, "f_16", &[], steps_16).steps, steps_16);
    assert_eq!(
        fault(&dag, "f_16", &[], steps_16 - 1, "budget").steps,
        steps_16 - 1
    );
    // f_17 requires 1,048,571 steps; global budget must clamp at 1,000,000.
    let baseline = fault(&dag, "f_17", &[], 1_000_000, "budget");
    assert_eq!(baseline.steps, 1_000_000);
    assert!(dag
        .program()
        .functions
        .iter()
        .any(|f| f.id == baseline.function));
    for requested in [1_500_000, u64::MAX] {
        let capped = execute(&dag, "f_17", &[], requested).expect_err("must cap at 1,000,000");
        assert_eq!(capped.code, "budget");
        assert_eq!(capped.steps, 1_000_000);
        assert_eq!(capped.function, baseline.function);
    }
}

#[test]
fn call_depth_limit_1024_and_no_host_stack_overflow() {
    let ok_chain = linear_call_chain(1_024, false);
    let ok = eval(&ok_chain, "c_0", &[], 10_000);
    assert_eq!(ok.value, integer(Primitive::U8, 42));
    assert_eq!(ok.steps, 1_024 * 3);

    let too_deep = linear_call_chain(1_025, false);
    // Call depth is checked before charging entry of c_1024 (step 3073).
    let failure = fault(&too_deep, "c_0", &[], 1_024 * 3, "call_depth");
    assert_eq!(failure.function, "c_1024");
    assert_eq!(failure.steps, 1_024 * 3);

    // Call depth also precedes parameter refinement checks on c_1024.
    let refined_deep = linear_call_chain(1_025, true);
    let refined_failure = fault(&refined_deep, "c_0", &[], 1_024 * 3 + 1, "call_depth");
    assert_eq!(refined_failure.function, "c_1024");
    assert_eq!(refined_failure.steps, 1_024 * 3 + 1);
}

#[test]
fn refinement_fault_attribution_local_isolation_and_determinism() {
    let snapshot = source(
        "
        module m;
        type Small = u8 where 1 <= value <= 5;
        fn raw_six()->u8 { return 6u8; }
        fn bad_callee_ret()->Small { return 6u8; }
        fn caller_let()->u8 { let x:Small = raw_six(); return x; }
        fn caller_ret()->Small { return raw_six(); }
        fn caller_delegates()->Small { return bad_callee_ret(); }
        fn helper(x:u8)->u8 { let t:u8 = x + 10; return t; }
        fn both()->u8 { return helper(1) + helper(2); }
    ",
    );
    let let_fault = fault(
        &snapshot,
        id(&snapshot, "m", "caller_let"),
        &[],
        100,
        "refinement",
    );
    assert_eq!(let_fault.function, id(&snapshot, "m", "caller_let"));

    let ret_fault = fault(
        &snapshot,
        id(&snapshot, "m", "caller_ret"),
        &[],
        100,
        "refinement",
    );
    assert_eq!(ret_fault.function, id(&snapshot, "m", "caller_ret"));

    let callee_fault = fault(
        &snapshot,
        id(&snapshot, "m", "caller_delegates"),
        &[],
        100,
        "refinement",
    );
    assert_eq!(callee_fault.function, id(&snapshot, "m", "bad_callee_ret"));

    // Passing function name instead of ID must fail with unknown_function at 0 steps.
    let by_name = fault(&snapshot, "both", &[], 100, "unknown_function");
    assert_eq!(by_name.function, "both");
    assert_eq!(by_name.steps, 0);

    let first = eval(&snapshot, id(&snapshot, "m", "both"), &[], 100);
    let second = eval(&snapshot, id(&snapshot, "m", "both"), &[], 100);
    assert_eq!(first.value, integer(Primitive::U8, 23));
    assert_eq!(first.value, second.value);
    assert_eq!(first.steps, second.steps);
    let repeat_fault = fault(
        &snapshot,
        id(&snapshot, "m", "caller_let"),
        &[],
        100,
        "refinement",
    );
    assert_eq!(repeat_fault.code, let_fault.code);
    assert_eq!(repeat_fault.function, let_fault.function);
    assert_eq!(repeat_fault.steps, let_fault.steps);
    assert_eq!(repeat_fault.message, let_fault.message);
}
