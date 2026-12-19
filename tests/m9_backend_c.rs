//! Independent M9 checked C11 backend differential tests comparing `cc -std=c11 -Wall -Wextra -Werror`
//! binaries against `verent::execute` across W1–W6 and arithmetic/conversion/loop fault cases.
//! Expectations derive strictly from `docs/SPECIFICATION.md` §17.3, §17.5 and D034 (no `src/` reads).

use serde_json::Value as Json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::{emit_c, emit_c_harness, execute, import_source, Primitive, Snapshot, Value};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m9-c-{}-{}",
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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn load_example(vrn: &str, manifest: &str) -> Snapshot {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let src = fs::read_to_string(dir.join(vrn)).expect("read example vrn");
    let man = fs::read(dir.join(manifest)).expect("read example manifest");
    import_source(&src, Some(&man)).expect("import example snapshot")
}

fn load_src(src: &str) -> Snapshot {
    import_source(src, None).unwrap_or_else(|d| {
        panic!(
            "valid C11 fixture rejected: {}\nsource:\n{src}",
            serde_json::to_string(&d).unwrap()
        )
    })
}

fn fn_id(snap: &Snapshot, module: &str, name: &str) -> String {
    snap.resolve(module, name)
        .unwrap_or_else(|| panic!("missing {module}.{name}"))
        .to_string()
}

fn compile_harness(scratch: &Scratch, snap: &Snapshot, id: &str, tag: &str) -> PathBuf {
    let c_src = emit_c_harness(snap, id).unwrap_or_else(|d| {
        panic!(
            "emit_c_harness failed for {tag}: {}",
            serde_json::to_string(&d).unwrap()
        )
    });
    let lower = c_src.to_ascii_lowercase();
    assert!(
        lower.contains("unverified") || lower.contains("wcet"),
        "{tag}: emitted C11 missing unverified target constraints comment"
    );
    let src_path = scratch.path(&format!("{tag}.c"));
    let bin_path = scratch.path(tag);
    fs::write(&src_path, &c_src).expect("write generated C file");
    let cc_out = Command::new("cc")
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-O1",
            src_path.to_str().unwrap(),
            "-o",
            bin_path.to_str().unwrap(),
        ])
        .output()
        .expect("invoke host cc");
    assert!(
        cc_out.status.success(),
        "C11 compile failed for {tag}:\nstderr: {}\n---source---\n{c_src}",
        String::from_utf8_lossy(&cc_out.stderr)
    );
    bin_path
}

fn run_bin(bin: &Path, args: &[String]) -> Output {
    Command::new(bin)
        .args(args)
        .output()
        .expect("run compiled C harness")
}

fn value_to_cli(v: &Value) -> String {
    match v {
        Value::Int { value, .. } => value.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Unit => "()".into(),
        other => panic!("non-scalar CLI arg: {other:?}"),
    }
}

fn value_to_json(v: &Value) -> Json {
    match v {
        Value::Int { ty, value } => {
            let tag = match ty {
                Primitive::U8 => "u8",
                Primitive::U16 => "u16",
                Primitive::U32 => "u32",
                Primitive::U64 => "u64",
                Primitive::I8 => "i8",
                Primitive::I16 => "i16",
                Primitive::I32 => "i32",
                Primitive::I64 => "i64",
                _ => unreachable!("non-integer int tag"),
            };
            serde_json::json!({"int": {"ty": tag, "value": value.to_string()}})
        }
        Value::Bool(b) => serde_json::json!({"bool": b}),
        Value::Unit => serde_json::json!("unit"),
        other => panic!("unexpected composite harness return: {other:?}"),
    }
}

fn assert_differential(bin: &Path, snap: &Snapshot, id: &str, args: &[Value], label: &str) {
    let cli_args: Vec<String> = args.iter().map(value_to_cli).collect();
    let c_out = run_bin(bin, &cli_args);
    match execute(snap, id, args, 100_000) {
        Ok(exec) => {
            assert!(
                c_out.status.success(),
                "{label}: execute returned Ok({:?}) but C faulted: {}",
                exec.value,
                String::from_utf8_lossy(&c_out.stderr)
            );
            let c_json: Json = serde_json::from_slice(&c_out.stdout).unwrap_or_else(|e| {
                panic!(
                    "{label}: invalid C stdout JSON: {e}\n{}",
                    String::from_utf8_lossy(&c_out.stdout)
                )
            });
            assert_eq!(
                c_json["value"],
                value_to_json(&exec.value),
                "{label}: C vs execute value mismatch"
            );
        }
        Err(fault) => {
            assert!(
                !c_out.status.success(),
                "{label}: execute faulted ({}) but C exited 0: {}",
                fault.code,
                String::from_utf8_lossy(&c_out.stdout)
            );
            let err_bytes = if !c_out.stderr.is_empty() {
                &c_out.stderr
            } else {
                &c_out.stdout
            };
            let c_err: Json = serde_json::from_slice(err_bytes).unwrap_or_else(|e| {
                panic!(
                    "{label}: invalid C fault JSON: {e}\nstderr={}\nstdout={}",
                    String::from_utf8_lossy(&c_out.stderr),
                    String::from_utf8_lossy(&c_out.stdout)
                )
            });
            assert_eq!(
                c_err["code"], fault.code,
                "{label}: C fault code mismatch vs execute"
            );
        }
    }
}

#[test]
fn emit_c_includes_unverified_target_constraints_and_cli_emits_compilable_harness() {
    let scratch = Scratch::new();
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let c_mod = emit_c(&adc).expect("emit_c on adc_verified");
    let lower = c_mod.to_ascii_lowercase();
    for term in ["unverified", "abi", "endian", "wcet", "stack"] {
        assert!(
            lower.contains(term),
            "emit_c header missing `{term}` constraint:\n{c_mod}"
        );
    }

    let snap_path = scratch.path("adc.json");
    fs::write(&snap_path, adc.canonical_json()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "emit-c",
            snap_path.to_str().unwrap(),
            "--harness",
            "metrology.adc_to_mv",
        ])
        .output()
        .expect("run verent emit-c");
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    let c_path = scratch.path("cli_adc.c");
    let bin_path = scratch.path("cli_adc");
    fs::write(&c_path, &out.stdout).unwrap();
    let cc = Command::new("cc")
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            c_path.to_str().unwrap(),
            "-o",
            bin_path.to_str().unwrap(),
        ])
        .output()
        .expect("compile cli emit-c output");
    assert!(
        cc.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let run = run_bin(&bin_path, &["4095".into()]);
    assert!(run.status.success());
    let j: Json = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(
        j["value"],
        serde_json::json!({"int": {"ty": "u32", "value": "3300"}})
    );
}

#[test]
fn differential_w1_adc_all_4096_inputs_and_refinement_fault() {
    let scratch = Scratch::new();
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let id = fn_id(&adc, "metrology", "adc_to_mv");
    let bin = compile_harness(&scratch, &adc, &id, "w1_adc");
    for sample in 0i128..=4095 {
        assert_differential(
            &bin,
            &adc,
            &id,
            &[Value::Int {
                ty: Primitive::U16,
                value: sample,
            }],
            &format!("w1_{sample}"),
        );
    }
    assert_differential(
        &bin,
        &adc,
        &id,
        &[Value::Int {
            ty: Primitive::U16,
            value: 4096,
        }],
        "w1_4096_refinement",
    );
}

#[test]
fn differential_w2_counter_w3_packet_w4_window_w5_energy_and_w6_fw_update() {
    let scratch = Scratch::new();

    // W2: all 256x2 inputs plus unchecked u8 add overflow at 255.
    let counter = load_example("counter.vrn", "counter.manifest.json");
    for name in ["next_saturating", "next_wrapping"] {
        let id = fn_id(&counter, "sequence", name);
        let bin = compile_harness(&scratch, &counter, &id, name);
        for v in 0i128..=255 {
            assert_differential(
                &bin,
                &counter,
                &id,
                &[Value::Int {
                    ty: Primitive::U8,
                    value: v,
                }],
                &format!("w2_{name}_{v}"),
            );
        }
    }
    let add_snap = load_src("module m;\nfn inc(x: u8) -> u8 { return x + 1u8; }\n");
    let inc_id = fn_id(&add_snap, "m", "inc");
    let inc_bin = compile_harness(&scratch, &add_snap, &inc_id, "w2_inc");
    assert_differential(
        &inc_bin,
        &add_snap,
        &inc_id,
        &[Value::Int {
            ty: Primitive::U8,
            value: 255,
        }],
        "w2_inc_255_overflow",
    );

    // W3: packet `validate_and_unwrap`.
    let w3 = load_example("w3_packet.vrn", "w3_packet.manifest.json");
    let w3_id = fn_id(&w3, "packet", "validate_and_unwrap");
    let w3_bin = compile_harness(&scratch, &w3, &w3_id, "w3_packet");
    for (m, v, l) in [
        (4242, 1, 512),
        (4242, 1, 1),
        (4242, 1, 1024),
        (9999, 1, 512),
        (4242, 2, 512),
        (4242, 1, 0),
        (4242, 1, 1025),
    ] {
        assert_differential(
            &w3_bin,
            &w3,
            &w3_id,
            &[
                Value::Int {
                    ty: Primitive::U16,
                    value: m,
                },
                Value::Int {
                    ty: Primitive::U8,
                    value: v,
                },
                Value::Int {
                    ty: Primitive::U16,
                    value: l,
                },
            ],
            &format!("w3_{m}_{v}_{l}"),
        );
    }

    // W4: window_sum, window_avg, window_get (incl. out_of_bounds).
    let w4 = load_example("w4_window.vrn", "w4_window.manifest.json");
    for name in ["window_sum", "window_avg"] {
        let id = fn_id(&w4, "window", name);
        let bin = compile_harness(&scratch, &w4, &id, name);
        for case in [
            [0, 0, 0, 0],
            [10, 20, 30, 40],
            [65_535, 65_535, 65_535, 65_535],
        ] {
            let args: Vec<Value> = case
                .into_iter()
                .map(|x| Value::Int {
                    ty: Primitive::U16,
                    value: x,
                })
                .collect();
            assert_differential(&bin, &w4, &id, &args, &format!("w4_{name}_{case:?}"));
        }
    }
    let get_id = fn_id(&w4, "window", "window_get");
    let get_bin = compile_harness(&scratch, &w4, &get_id, "w4_get");
    for idx in [0, 1, 2, 3, 4] {
        let mut args: Vec<Value> = [10, 20, 30, 40]
            .into_iter()
            .map(|x| Value::Int {
                ty: Primitive::U16,
                value: x,
            })
            .collect();
        args.push(Value::Int {
            ty: Primitive::U32,
            value: idx,
        });
        assert_differential(&get_bin, &w4, &get_id, &args, &format!("w4_get_{idx}"));
    }

    // W5: accumulate_saturating and is_overflow.
    let w5 = load_example("w5_energy.vrn", "w5_energy.manifest.json");
    let max_u32 = u32::MAX as i128;
    for name in ["accumulate_saturating", "is_overflow"] {
        let id = fn_id(&w5, "energy", name);
        let bin = compile_harness(&scratch, &w5, &id, name);
        for (a, b) in [
            (100, 50),
            (max_u32, 0),
            (0, max_u32),
            (max_u32 - 5, 5),
            (max_u32 - 5, 6),
            (max_u32, 1),
        ] {
            assert_differential(
                &bin,
                &w5,
                &id,
                &[
                    Value::Int {
                        ty: Primitive::U32,
                        value: a,
                    },
                    Value::Int {
                        ty: Primitive::U32,
                        value: b,
                    },
                ],
                &format!("w5_{name}_{a}_{b}"),
            );
        }
    }

    // W6: all 25 (state 0..=4, event 0..=4) pairs.
    let w6 = load_example("w6_fw_update.vrn", "w6_fw_update.manifest.json");
    let w6_id = fn_id(&w6, "fw_update", "step_code");
    let w6_bin = compile_harness(&scratch, &w6, &w6_id, "w6_fw_update");
    for state in 0i128..=4 {
        for event in 0i128..=4 {
            assert_differential(
                &w6_bin,
                &w6,
                &w6_id,
                &[
                    Value::Int {
                        ty: Primitive::U8,
                        value: state,
                    },
                    Value::Int {
                        ty: Primitive::U8,
                        value: event,
                    },
                ],
                &format!("w6_{state}_{event}"),
            );
        }
    }
}

#[test]
fn differential_arithmetic_conversion_and_loop_faults_match_execute() {
    let scratch = Scratch::new();
    let snap = load_src(
        r#"
module f;

fn div_i8(a: i8, b: i8) -> i8 {
    return a / b;
}

fn narrow_u8(x: u16) -> u8 {
    return convert<u8>(x);
}

fn bad_inv(n: u32) -> u32 {
    for i: u32 in 0u32..n acc total: u32 = 0u32 invariant total < 2u32 {
        total + 1u32
    }
    return total;
}

fn range_loop(start: u32, end: u32) -> u32 {
    for i: u32 in start..end acc total: u32 = 0u32 {
        total + 1u32
    }
    return total;
}
"#,
    );

    let div_id = fn_id(&snap, "f", "div_i8");
    let div_bin = compile_harness(&scratch, &snap, &div_id, "div_i8");
    assert_differential(
        &div_bin,
        &snap,
        &div_id,
        &[
            Value::Int {
                ty: Primitive::I8,
                value: -128,
            },
            Value::Int {
                ty: Primitive::I8,
                value: -1,
            },
        ],
        "i8_min_div_neg_one",
    );
    assert_differential(
        &div_bin,
        &snap,
        &div_id,
        &[
            Value::Int {
                ty: Primitive::I8,
                value: 10,
            },
            Value::Int {
                ty: Primitive::I8,
                value: 0,
            },
        ],
        "i8_div_by_zero",
    );
    assert_differential(
        &div_bin,
        &snap,
        &div_id,
        &[
            Value::Int {
                ty: Primitive::I8,
                value: -7,
            },
            Value::Int {
                ty: Primitive::I8,
                value: 2,
            },
        ],
        "i8_trunc_toward_zero",
    );

    let narrow_id = fn_id(&snap, "f", "narrow_u8");
    let narrow_bin = compile_harness(&scratch, &snap, &narrow_id, "narrow_u8");
    assert_differential(
        &narrow_bin,
        &snap,
        &narrow_id,
        &[Value::Int {
            ty: Primitive::U16,
            value: 300,
        }],
        "convert_u8_300",
    );
    assert_differential(
        &narrow_bin,
        &snap,
        &narrow_id,
        &[Value::Int {
            ty: Primitive::U16,
            value: 255,
        }],
        "convert_u8_255",
    );

    let inv_id = fn_id(&snap, "f", "bad_inv");
    let inv_bin = compile_harness(&scratch, &snap, &inv_id, "bad_inv");
    assert_differential(
        &inv_bin,
        &snap,
        &inv_id,
        &[Value::Int {
            ty: Primitive::U32,
            value: 3,
        }],
        "loop_invariant_fault",
    );

    let loop_id = fn_id(&snap, "f", "range_loop");
    let loop_bin = compile_harness(&scratch, &snap, &loop_id, "range_loop");
    assert_differential(
        &loop_bin,
        &snap,
        &loop_id,
        &[
            Value::Int {
                ty: Primitive::U32,
                value: 5,
            },
            Value::Int {
                ty: Primitive::U32,
                value: 4,
            },
        ],
        "loop_limit_reversed",
    );
    assert_differential(
        &loop_bin,
        &snap,
        &loop_id,
        &[
            Value::Int {
                ty: Primitive::U32,
                value: 0,
            },
            Value::Int {
                ty: Primitive::U32,
                value: 1025,
            },
        ],
        "loop_limit_over_1024",
    );
}
