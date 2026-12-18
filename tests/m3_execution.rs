//! Independent M3 evaluator tests. Expectations derive from §§7 and 11 and W1/W2.
#[allow(dead_code)]
mod support;

use serde_json::Value as Json;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use support::{binary, call, function, int, module, primitive};
use verent::{
    execute, export_source, import_source, Execution, Fault, Op, Primitive, Snapshot, Stmt, Value,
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
    assert_eq!(results[0], 0);
    assert_eq!(results[4095], 3300);
    assert!(results.windows(2).all(|pair| pair[0] <= pair[1]));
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
    let snapshot = example("counter.vrn");
    for name in ["next_saturating", "next_wrapping"] {
        let function = id(&snapshot, "sequence", name);
        for input in 0i128..=255 {
            let expected = if name == "next_saturating" {
                (input + 1).min(255)
            } else {
                (input + 1) % 256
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
        }
        for invalid in [-1, 256] {
            fault(
                &snapshot,
                function,
                &[integer(Primitive::U8, invalid)],
                100_000,
                "invalid_value",
            );
        }
    }
    let ordinary = source("module m; fn inc(x:u8)->u8 { return x+1; }");
    fault(
        &ordinary,
        id(&ordinary, "m", "inc"),
        &[integer(Primitive::U8, 255)],
        5,
        "overflow",
    );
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
