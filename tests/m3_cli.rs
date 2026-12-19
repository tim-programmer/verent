//! Independent M3 CLI acceptance tests for `verent run`, derived from §11.3.
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::{
    import_source, Expr, Function, Module, Op, Primitive, Program, Snapshot, Stmt, TypeRef,
    MAX_JSON_BYTES,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m3-cli-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test directory: {e}"),
            }
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(args)
        .output()
        .expect("launch Verent binary")
}

fn successful(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr on success: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn assert_json_fault(
    output: Output,
    expected_code: &str,
    expected_function: &str,
    expected_steps: Option<u64>,
) -> Value {
    assert!(!output.status.success(), "expected fault exit status");
    assert!(
        output.stdout.is_empty(),
        "no stdout on fault: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    // Matches the CLI's newline convention for JSON outputs (`inspect` and stderr).
    assert!(
        output.stderr.ends_with(b"\n"),
        "expected trailing newline on stderr fault: {:?}",
        output.stderr
    );
    let value: Value = serde_json::from_slice(&output.stderr).expect("JSON fault on stderr");
    let obj = value.as_object().expect("fault must be a JSON object");
    assert_eq!(obj.len(), 4, "unexpected fault fields: {value}");
    assert_eq!(value["code"], expected_code, "fault: {value}");
    assert_eq!(value["function"], expected_function, "fault: {value}");
    let steps = value["steps"].as_u64().expect("fault steps must be u64");
    if let Some(expected) = expected_steps {
        assert_eq!(steps, expected, "fault: {value}");
    }
    assert!(
        value["message"].as_str().is_some_and(|s| !s.is_empty()),
        "missing fault message: {value}"
    );
    // D019 (A5): compact JSON in §11.2 Fault field order + single trailing LF.
    let expected_wire = format!(
        r#"{{"code":{},"function":{},"steps":{},"message":{}}}"#,
        serde_json::to_string(&value["code"]).unwrap(),
        serde_json::to_string(&value["function"]).unwrap(),
        steps,
        serde_json::to_string(&value["message"]).unwrap(),
    );
    assert_eq!(
        String::from_utf8(output.stderr).expect("UTF-8 stderr"),
        format!("{expected_wire}\n"),
        "unexpected fault wire format or field order"
    );
    value
}

fn assert_diagnostic(output: Output, label: &str) -> Value {
    assert!(!output.status.success(), "expected failure for {label}");
    assert!(
        output.stdout.is_empty(),
        "no stdout on failure for {label}: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let value: Value = serde_json::from_slice(&output.stderr).unwrap_or_else(|e| {
        panic!(
            "expected structured diagnostic JSON for {label}: {e}; stderr={}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    let obj = value.as_object().expect("diagnostic must be a JSON object");
    assert_eq!(
        obj.len(),
        4,
        "unexpected diagnostic fields for {label}: {value}"
    );
    for field in ["code", "path", "message"] {
        assert!(
            value[field].as_str().is_some_and(|s| !s.is_empty()),
            "missing diagnostic field `{field}` for {label}: {value}"
        );
    }
    assert!(
        value["entity"].is_null() || value["entity"].is_string(),
        "invalid diagnostic entity for {label}: {value}"
    );
    value
}

fn assert_run_diagnostic(output: Output, expected_code: &str, label: &str) -> Value {
    let diag = assert_diagnostic(output, label);
    assert_eq!(
        diag["code"], expected_code,
        "unexpected diagnostic code for {label}: {diag}"
    );
    let path = diag["path"].as_str().unwrap();
    assert!(
        path.starts_with("/run/"),
        "expected /run/ path prefix for {label}: {diag}"
    );
    diag
}

fn write_source_snapshot(scratch: &Scratch, name: &str, src: &str) -> (PathBuf, Snapshot) {
    let snapshot = import_source(src, None).expect("valid source fixture");
    let path = scratch.write(name, &snapshot.canonical_json());
    (path, snapshot)
}

fn import_example_snapshot(scratch: &Scratch, example: &str, out: &str) -> (PathBuf, Snapshot) {
    let src_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(example);
    let bytes = successful(run_cli(&["import", src_path.to_str().unwrap()]));
    let snapshot = Snapshot::from_json(&bytes).expect("valid imported example snapshot");
    let path = scratch.write(out, &bytes);
    (path, snapshot)
}

fn run_snapshot(snapshot_path: &Path, target: &str, extra: &[&str]) -> Output {
    let mut args = vec!["run", snapshot_path.to_str().unwrap(), target];
    args.extend_from_slice(extra);
    run_cli(&args)
}

fn binary_call_dag(levels: usize) -> Snapshot {
    let mut functions = Vec::with_capacity(levels + 1);
    functions.push(Function {
        schema: 1,
        id: "f_0".into(),
        module: "m".into(),
        name: "f0".into(),
        params: vec![],
        result: TypeRef::Primitive(Primitive::U8),
        body: vec![Stmt::Return(Expr::Int {
            ty: Primitive::U8,
            value: "0".into(),
        })],
        requires: Vec::new(),
        ensures: Vec::new(),
    });
    for level in 1..=levels {
        let prev = format!("f_{}", level - 1);
        functions.push(Function {
            schema: 1,
            id: format!("f_{level}"),
            module: "m".into(),
            name: format!("f{level}"),
            params: vec![],
            result: TypeRef::Primitive(Primitive::U8),
            body: vec![Stmt::Return(Expr::Binary {
                op: Op::Add,
                left: Box::new(Expr::Call {
                    function: prev.clone(),
                    args: vec![],
                }),
                right: Box::new(Expr::Call {
                    function: prev,
                    args: vec![],
                }),
            })],
            requires: Vec::new(),
            ensures: Vec::new(),
        });
    }
    Snapshot::accept(Program {
        schema: 1,
        modules: vec![Module {
            schema: 1,
            id: "m".into(),
            name: "m".into(),
            imports: vec![],
        }],
        types: vec![],
        functions,
    })
    .expect("valid binary call DAG")
}

fn linear_call_chain(depth: usize) -> Snapshot {
    let mut functions = Vec::with_capacity(depth);
    for level in 0..depth {
        let body = if level + 1 == depth {
            vec![Stmt::Return(Expr::Int {
                ty: Primitive::U8,
                value: "42".into(),
            })]
        } else {
            vec![Stmt::Return(Expr::Call {
                function: format!("c_{}", level + 1),
                args: vec![],
            })]
        };
        functions.push(Function {
            schema: 1,
            id: format!("c_{level}"),
            module: "m".into(),
            name: format!("c{level}"),
            params: vec![],
            result: TypeRef::Primitive(Primitive::U8),
            body,
            requires: Vec::new(),
            ensures: Vec::new(),
        });
    }
    Snapshot::accept(Program {
        schema: 1,
        modules: vec![Module {
            schema: 1,
            id: "m".into(),
            name: "m".into(),
            imports: vec![],
        }],
        types: vec![],
        functions,
    })
    .expect("valid linear call chain")
}

#[test]
fn cli_run_w1_adc_exact_output_endpoints_and_round_trip() {
    let scratch = Scratch::new();
    let (snap_path, snapshot) = import_example_snapshot(&scratch, "adc.vrn", "adc.json");
    let before = fs::read(&snap_path).unwrap();
    let adc_id = snapshot
        .resolve("metrology", "adc_to_mv")
        .expect("metrology.adc_to_mv");

    // Exact §11.3 output string plus the CLI JSON newline convention (`inspect`/stderr).
    let out_4095 = successful(run_snapshot(&snap_path, "metrology.adc_to_mv", &["4095"]));
    assert_eq!(
        out_4095,
        br#"{"value":{"int":{"ty":"u32","value":"3300"}},"steps":8}"#
            .iter()
            .copied()
            .chain(std::iter::once(b'\n'))
            .collect::<Vec<_>>()
    );
    let repeat_4095 = successful(run_snapshot(&snap_path, "metrology.adc_to_mv", &["4095"]));
    assert_eq!(repeat_4095, out_4095, "determinism across repeated runs");

    for (sample, expected_mv) in [("0", "0"), ("2048", "1650")] {
        let out = successful(run_snapshot(&snap_path, "metrology.adc_to_mv", &[sample]));
        assert_eq!(
            out,
            format!(r#"{{"value":{{"int":{{"ty":"u32","value":"{expected_mv}"}}}},"steps":8}}"#)
                .into_bytes()
                .into_iter()
                .chain(std::iter::once(b'\n'))
                .collect::<Vec<_>>()
        );
    }

    let ok_exact = successful(run_snapshot(
        &snap_path,
        "metrology.adc_to_mv",
        &["--steps", "8", "4095"],
    ));
    assert_eq!(ok_exact, out_4095);

    let fault_4096_out = run_snapshot(&snap_path, "metrology.adc_to_mv", &["4096"]);
    let fault_4096_stderr = fault_4096_out.stderr.clone();
    assert_json_fault(fault_4096_out, "refinement", adc_id, Some(1));
    let fault_4096_repeat = run_snapshot(&snap_path, "metrology.adc_to_mv", &["4096"]);
    assert_eq!(
        fault_4096_repeat.stderr, fault_4096_stderr,
        "deterministic fault output across repeated runs"
    );

    assert_json_fault(
        run_snapshot(&snap_path, "metrology.adc_to_mv", &["--steps", "7", "4095"]),
        "budget",
        adc_id,
        Some(7),
    );
    assert_json_fault(
        run_snapshot(&snap_path, "metrology.adc_to_mv", &["--steps", "1", "4095"]),
        "budget",
        adc_id,
        Some(1),
    );
    // D019 (A2): --steps 0 executes with 0 budget and faults `budget` at 0 steps.
    assert_json_fault(
        run_snapshot(&snap_path, "metrology.adc_to_mv", &["--steps", "0", "4095"]),
        "budget",
        adc_id,
        Some(0),
    );
    assert_json_fault(
        run_snapshot(&snap_path, "metrology.adc_to_mv", &["--steps", "0", "4096"]),
        "budget",
        adc_id,
        Some(0),
    );

    assert_eq!(
        fs::read(&snap_path).unwrap(),
        before,
        "verent run must not mutate the snapshot file"
    );
}

#[test]
fn cli_run_w2_counter_policies_and_ordinary_add_overflow() {
    let scratch = Scratch::new();
    let (counter_path, _) = import_example_snapshot(&scratch, "counter.vrn", "counter.json");
    // Step counts derived independently from §11.2: 9 for non-255 path, 7 for 255 path.
    for (target, input, expected, expected_steps) in [
        ("sequence.next_saturating", "0", "1", 9),
        ("sequence.next_saturating", "254", "255", 9),
        ("sequence.next_saturating", "255", "255", 7),
        ("sequence.next_wrapping", "0", "1", 9),
        ("sequence.next_wrapping", "254", "255", 9),
        ("sequence.next_wrapping", "255", "0", 7),
    ] {
        let stdout = successful(run_snapshot(&counter_path, target, &[input]));
        assert_eq!(
            stdout,
            format!(
                r#"{{"value":{{"int":{{"ty":"u8","value":"{expected}"}}}},"steps":{expected_steps}}}"#
            )
            .into_bytes()
            .into_iter()
            .chain(std::iter::once(b'\n'))
            .collect::<Vec<_>>(),
            "{target}({input})"
        );
    }

    let (inc_path, inc_snap) = write_source_snapshot(
        &scratch,
        "inc.json",
        "module m; fn inc(x:u8)->u8 { return x+1; }",
    );
    let inc_id = inc_snap.resolve("m", "inc").unwrap();
    assert_json_fault(
        run_snapshot(&inc_path, "m.inc", &["255"]),
        "overflow",
        inc_id,
        Some(5),
    );
}

#[test]
fn cli_round_trip_w1_adc_and_w2_counter_examples_with_and_without_manifest() {
    let scratch = Scratch::new();
    let examples_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    for (stem, checks) in [
        (
            "adc",
            vec![(
                "metrology.adc_to_mv",
                "4095",
                r#"{"value":{"int":{"ty":"u32","value":"3300"}},"steps":8}"#,
            )],
        ),
        (
            "counter",
            vec![
                (
                    "sequence.next_saturating",
                    "255",
                    r#"{"value":{"int":{"ty":"u8","value":"255"}},"steps":7}"#,
                ),
                (
                    "sequence.next_wrapping",
                    "255",
                    r#"{"value":{"int":{"ty":"u8","value":"0"}},"steps":7}"#,
                ),
            ],
        ),
    ] {
        let vrn = examples_dir.join(format!("{stem}.vrn"));
        let manifest = examples_dir.join(format!("{stem}.manifest.json"));
        let expected_vrn = fs::read(&vrn).unwrap();
        let expected_manifest = fs::read(&manifest).unwrap();

        let snap_bytes = successful(run_cli(&[
            "import",
            vrn.to_str().unwrap(),
            manifest.to_str().unwrap(),
        ]));
        let snap_path = scratch.write(&format!("{stem}.with_manifest.json"), &snap_bytes);

        let out_vrn = scratch.path(&format!("{stem}.export.vrn"));
        let out_manifest = scratch.path(&format!("{stem}.export.manifest.json"));
        successful(run_cli(&[
            "export",
            snap_path.to_str().unwrap(),
            out_vrn.to_str().unwrap(),
            out_manifest.to_str().unwrap(),
        ]));
        assert_eq!(fs::read(&out_vrn).unwrap(), expected_vrn, "{stem}.vrn");
        assert_eq!(
            fs::read(&out_manifest).unwrap(),
            expected_manifest,
            "{stem}.manifest.json"
        );
        let reimported = successful(run_cli(&[
            "import",
            out_vrn.to_str().unwrap(),
            out_manifest.to_str().unwrap(),
        ]));
        assert_eq!(reimported, snap_bytes, "{stem} reimport bytes");

        // Import without manifest produces deterministic standalone snapshot & executes identically.
        let standalone_1 = successful(run_cli(&["import", vrn.to_str().unwrap()]));
        let standalone_2 = successful(run_cli(&["import", vrn.to_str().unwrap()]));
        assert_eq!(standalone_1, standalone_2, "{stem} standalone determinism");
        let standalone_path = scratch.write(&format!("{stem}.standalone.json"), &standalone_1);
        for (target, arg, expected_json) in checks {
            let run_out = successful(run_snapshot(&standalone_path, target, &[arg]));
            assert_eq!(
                String::from_utf8(run_out).unwrap(),
                format!("{expected_json}\n"),
                "{stem} standalone run {target}({arg})"
            );
        }
    }
}

#[test]
fn cli_run_bool_unit_signed_wide_and_mixed_args_shapes() {
    let scratch = Scratch::new();
    let (path, _) = write_source_snapshot(
        &scratch,
        "shapes.json",
        "
        module m;
        fn id_bool(x:bool)->bool { return x; }
        fn id_unit(x:unit)->unit { return x; }
        fn id_i16(x:i16)->i16 { return x; }
        fn id_i64(x:i64)->i64 { return x; }
        fn id_u64(x:u64)->u64 { return x; }
        fn mixed(a:u8,b:i16,c:bool,d:unit)->bool { return (a == 255) && (b == -10) && c && (d == ()); }
    ",
    );

    assert_eq!(
        successful(run_snapshot(&path, "m.id_bool", &["true"])),
        b"{\"value\":{\"bool\":true},\"steps\":3}\n"
    );
    assert_eq!(
        successful(run_snapshot(&path, "m.id_bool", &["false"])),
        b"{\"value\":{\"bool\":false},\"steps\":3}\n"
    );
    assert_eq!(
        successful(run_snapshot(&path, "m.id_unit", &["()"])),
        b"{\"value\":\"unit\",\"steps\":3}\n"
    );
    // Negative signed arg must not be misparsed as an unknown CLI flag.
    assert_eq!(
        successful(run_snapshot(&path, "m.id_i16", &["-10"])),
        b"{\"value\":{\"int\":{\"ty\":\"i16\",\"value\":\"-10\"}},\"steps\":3}\n"
    );
    assert_eq!(
        successful(run_snapshot(&path, "m.id_i16", &["--steps", "10", "-10"])),
        b"{\"value\":{\"int\":{\"ty\":\"i16\",\"value\":\"-10\"}},\"steps\":3}\n"
    );
    assert_eq!(
        successful(run_snapshot(&path, "m.id_i64", &["-9223372036854775808"])),
        b"{\"value\":{\"int\":{\"ty\":\"i64\",\"value\":\"-9223372036854775808\"}},\"steps\":3}\n"
    );
    assert_eq!(
        successful(run_snapshot(&path, "m.id_u64", &["18446744073709551615"])),
        b"{\"value\":{\"int\":{\"ty\":\"u64\",\"value\":\"18446744073709551615\"}},\"steps\":3}\n"
    );
    let mixed: Value = serde_json::from_slice(&successful(run_snapshot(
        &path,
        "m.mixed",
        &["255", "-10", "true", "()"],
    )))
    .unwrap();
    assert_eq!(mixed["value"], json!({"bool": true}));
}

#[test]
fn cli_run_default_budget_100000_and_steps_override() {
    let scratch = Scratch::new();
    let dag = binary_call_dag(14);
    let dag_path = scratch.write("dag14.json", &dag.canonical_json());
    let needed = 8 * (1u64 << 14) - 5; // 131,067 (> 100,000 default, < 1,000,000 cap)

    // Default budget is 100,000 steps per §11.3.
    let default_fault = run_snapshot(&dag_path, "m.f14", &[]);
    let default_json: Value =
        serde_json::from_slice(&default_fault.stderr).expect("JSON fault on stderr");
    assert!(!default_fault.status.success());
    assert!(default_fault.stdout.is_empty());
    assert_eq!(default_json["code"], "budget");
    assert_eq!(default_json["steps"], 100_000);
    assert!(dag
        .program()
        .functions
        .iter()
        .any(|f| f.id == default_json["function"].as_str().unwrap()));

    let under = (needed - 1).to_string();
    let under_fault = run_snapshot(&dag_path, "m.f14", &["--steps", &under]);
    let under_json: Value =
        serde_json::from_slice(&under_fault.stderr).expect("JSON fault on stderr");
    assert!(!under_fault.status.success());
    assert!(under_fault.stdout.is_empty());
    assert_eq!(under_json["code"], "budget");
    assert_eq!(under_json["steps"], needed - 1);

    let exact = needed.to_string();
    let ok = successful(run_snapshot(&dag_path, "m.f14", &["--steps", &exact]));
    assert_eq!(
        ok,
        format!(r#"{{"value":{{"int":{{"ty":"u8","value":"0"}}}},"steps":{needed}}}"#)
            .into_bytes()
            .into_iter()
            .chain(std::iter::once(b'\n'))
            .collect::<Vec<_>>()
    );

    let max_cap = successful(run_snapshot(&dag_path, "m.f14", &["--steps", "1000000"]));
    assert_eq!(max_cap, ok);
    // D019 (A2): N > 1,000,000 is accepted and clamped to 1,000,000 per §11.2.
    let over_cap = successful(run_snapshot(&dag_path, "m.f14", &["--steps", "1000001"]));
    assert_eq!(over_cap, ok);

    let dag17 = binary_call_dag(17);
    let dag17_path = scratch.write("dag17.json", &dag17.canonical_json());
    let at_cap = run_snapshot(&dag17_path, "m.f17", &["--steps", "1000000"]);
    assert!(!at_cap.status.success());
    assert!(at_cap.stdout.is_empty());
    let at_cap_json: Value = serde_json::from_slice(&at_cap.stderr).expect("JSON fault");
    assert_eq!(at_cap_json["code"], "budget");
    assert_eq!(at_cap_json["steps"], 1_000_000);
    let capped_fn = at_cap_json["function"].as_str().unwrap();
    for requested in ["1000001", "18446744073709551615"] {
        assert_json_fault(
            run_snapshot(&dag17_path, "m.f17", &["--steps", requested]),
            "budget",
            capped_fn,
            Some(1_000_000),
        );
    }
}

#[test]
fn cli_run_additional_execution_faults_on_stderr() {
    let scratch = Scratch::new();
    let (path, snap) = write_source_snapshot(
        &scratch,
        "faults.json",
        "
        module m;
        fn div0(x:u8)->u8 { return 10 / x; }
        fn narrow(x:u16)->u8 { return convert<u8>(x); }
    ",
    );
    assert_json_fault(
        run_snapshot(&path, "m.div0", &["0"]),
        "division_by_zero",
        snap.resolve("m", "div0").unwrap(),
        Some(5),
    );
    assert_json_fault(
        run_snapshot(&path, "m.narrow", &["256"]),
        "conversion",
        snap.resolve("m", "narrow").unwrap(),
        Some(4),
    );

    let chain = linear_call_chain(1_025);
    let chain_path = scratch.write("chain.json", &chain.canonical_json());
    assert_json_fault(
        run_snapshot(&chain_path, "m.c0", &[]),
        "call_depth",
        "c_1024",
        Some(1_024 * 3),
    );
}

#[test]
fn cli_run_setup_failures_unknown_targets_bad_args_and_bad_steps() {
    let scratch = Scratch::new();
    let (path, snap) = write_source_snapshot(
        &scratch,
        "args.json",
        "
        module m;
        type Small = u16 where value <= 4095;
        fn take_u16(x:Small)->u16 { return x; }
        fn take_bool(x:bool)->bool { return x; }
        fn take_unit(x:unit)->unit { return x; }
    ",
    );
    let take_u16_id = snap.resolve("m", "take_u16").unwrap();

    // D019 (A3): unresolvable or non-function MODULE.FUNCTION → `unknown_reference` diagnostic.
    for target in ["absent.take_u16", "m.absent", "m.Small"] {
        assert_run_diagnostic(
            run_snapshot(&path, target, &["0"]),
            "unknown_reference",
            target,
        );
    }
    // D019 (A3): malformed target → `usage` diagnostic.
    for malformed_target in ["take_u16", "a.b.c", ".take_u16", "m.", ""] {
        assert_run_diagnostic(
            run_snapshot(&path, malformed_target, &["0"]),
            "usage",
            &format!("target {malformed_target:?}"),
        );
    }

    // D019 (A3): badly spelled or wrong-kind argument → `invalid_literal` diagnostic.
    for bad in [
        "+1", "01", "-0", "1u16", "1_000", " 1", "1 ", "", "true", "()",
    ] {
        assert_run_diagnostic(
            run_snapshot(&path, "m.take_u16", &[bad]),
            "invalid_literal",
            &format!("u16 arg {bad:?}"),
        );
    }
    for bad in ["True", "FALSE", "1", "0", "()", ""] {
        assert_run_diagnostic(
            run_snapshot(&path, "m.take_bool", &[bad]),
            "invalid_literal",
            &format!("bool arg {bad:?}"),
        );
    }
    for bad in ["unit", "true", "0", ""] {
        assert_run_diagnostic(
            run_snapshot(&path, "m.take_unit", &[bad]),
            "invalid_literal",
            &format!("unit arg {bad:?}"),
        );
    }

    // D019 (A3): canonically spelled integers outside their primitive range
    // are passed to execute → Fault `invalid_value` at 1 step.
    for out_of_range in [
        "-1",
        "65536",
        "-170141183460469231731687303715884105728",
        "170141183460469231731687303715884105727",
        "-99999999999999999999999999999999999999999",
        "99999999999999999999999999999999999999999",
    ] {
        assert_json_fault(
            run_snapshot(&path, "m.take_u16", &[out_of_range]),
            "invalid_value",
            take_u16_id,
            Some(1),
        );
    }

    // D019 (A3): wrong argument count → `arity` diagnostic.
    assert_run_diagnostic(
        run_snapshot(&path, "m.take_u16", &[]),
        "arity",
        "too few args",
    );
    assert_run_diagnostic(
        run_snapshot(&path, "m.take_u16", &["1", "2"]),
        "arity",
        "too many args",
    );

    // D019 (A1): `--steps N` requires canonical unsigned decimal within u64;
    // missing or malformed N → `usage` diagnostic.
    for extra in [
        vec!["--steps"],
        vec!["--steps", "abc", "0"],
        vec!["--steps", "-1", "0"],
        vec!["--steps", "+10", "0"],
        vec!["--steps", "010", "0"],
        vec!["--steps", "1_000", "0"],
        vec!["--steps", "1.5", "0"],
        vec!["--steps", "", "0"],
        vec!["--steps", "18446744073709551616", "0"],
    ] {
        assert_run_diagnostic(
            run_snapshot(&path, "m.take_u16", &extra),
            "usage",
            &format!("steps {extra:?}"),
        );
    }
}

#[test]
fn cli_run_revalidates_snapshot_and_accepts_noncanonical_valid_json() {
    let scratch = Scratch::new();
    let noncanonical = scratch.write(
        "pretty.json",
        br#"{
  "functions": [
    {
      "body": [
        { "return": { "read": "arg_x" } }
      ],
      "result": { "primitive": "u16" },
      "params": [
        { "ty": { "named": "t_s" }, "name": "x", "id": "arg_x" }
      ],
      "name": "f",
      "module": "mod_m",
      "id": "fn_f",
      "schema": 1
    }
  ],
  "types": [
    {
      "bounds": { "max": "4095", "min": "0" },
      "repr": "u16",
      "name": "Small",
      "module": "mod_m",
      "id": "t_s",
      "schema": 2
    }
  ],
  "modules": [
    { "imports": [], "name": "m", "id": "mod_m", "schema": 1 }
  ],
  "schema": 2
}"#,
    );
    assert_eq!(
        successful(run_snapshot(&noncanonical, "m.f", &["4095"])),
        b"{\"value\":{\"int\":{\"ty\":\"u16\",\"value\":\"4095\"}},\"steps\":3}\n"
    );

    let missing = scratch.path("missing.json");
    let err = assert_diagnostic(run_snapshot(&missing, "m.f", &["0"]), "missing snapshot");
    assert_eq!(err["code"], "io");

    let valid_bytes = fs::read(&noncanonical).unwrap();
    let mut bad_bounds: Value = serde_json::from_slice(&valid_bytes).unwrap();
    bad_bounds["types"][0]["bounds"] = json!({"min": "10", "max": "5"});
    let mut bad_schema: Value = serde_json::from_slice(&valid_bytes).unwrap();
    bad_schema["types"][0]["schema"] = json!(1);
    let mut unsupported_schema: Value = serde_json::from_slice(&valid_bytes).unwrap();
    unsupported_schema["schema"] = json!(3);
    let mut ill_typed: Value = serde_json::from_slice(&valid_bytes).unwrap();
    ill_typed["functions"][0]["result"] = json!({"primitive": "bool"});
    let mut extra_field: Value = serde_json::from_slice(&valid_bytes).unwrap();
    extra_field["extra"] = json!(true);

    let mut over_limit = vec![b' '; MAX_JSON_BYTES + 1 - valid_bytes.len()];
    over_limit.extend_from_slice(&valid_bytes);

    let cases: [(&str, Vec<u8>); 9] = [
        ("invalid_utf8.json", b"\xff".to_vec()),
        ("trailing.json", b"{}{}".to_vec()),
        (
            "duplicate_key.json",
            br#"{"schema":1,"schema":1,"modules":[],"types":[],"functions":[]}"#.to_vec(),
        ),
        ("bad_bounds.json", serde_json::to_vec(&bad_bounds).unwrap()),
        ("bad_schema.json", serde_json::to_vec(&bad_schema).unwrap()),
        (
            "unsupported_schema.json",
            serde_json::to_vec(&unsupported_schema).unwrap(),
        ),
        ("ill_typed.json", serde_json::to_vec(&ill_typed).unwrap()),
        (
            "extra_field.json",
            serde_json::to_vec(&extra_field).unwrap(),
        ),
        ("over_limit.json", over_limit),
    ];
    for (filename, bytes) in cases {
        let bad_path = scratch.write(filename, &bytes);
        let diag = assert_diagnostic(run_snapshot(&bad_path, "m.f", &["0"]), filename);
        if filename == "over_limit.json" {
            assert_eq!(diag["code"], "resource_limit");
        }
    }
}

#[test]
fn cli_help_lists_run_and_missing_args_fail() {
    let help = String::from_utf8(successful(run_cli(&["--help"]))).unwrap();
    assert!(
        help.contains("verent run"),
        "help lacks `verent run`: {help}"
    );
    let scratch = Scratch::new();
    let (path, _) =
        write_source_snapshot(&scratch, "one.json", "module m; fn f()->u8 { return 1u8; }");
    assert_diagnostic(run_cli(&["run"]), "run without args");
    assert_diagnostic(
        run_cli(&["run", path.to_str().unwrap()]),
        "run without target",
    );
}

#[cfg(target_os = "linux")]
#[test]
fn cli_run_reports_buffered_stdout_flush_failure() {
    let scratch = Scratch::new();
    let (path, _) =
        write_source_snapshot(&scratch, "one.json", "module m; fn f()->u8 { return 1u8; }");
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("Linux /dev/full");
    let output = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(["run", path.to_str().unwrap(), "m.f"])
        .stdout(std::process::Stdio::from(full))
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    let err = assert_diagnostic(output, "stdout /dev/full");
    // Consistent with M2-D02 and §10.4 CLI write error handling.
    assert_eq!(err["code"], "io");
    assert_eq!(err["path"], "/stdout");
}
