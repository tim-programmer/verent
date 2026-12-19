//! Independent acceptance, differential, fault-parity, and CLI tests for the optional
//! textual LLVM IR backend (`src/backend_llvm.rs`). Expectations derive strictly from
//! `docs/SPECIFICATION.md` §19 and `docs/DECISIONS.md` D036 (no `src/` reads).

use serde_json::Value as Json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::{
    emit_c_harness, emit_llvm, emit_llvm_harness, execute, import_source, Primitive, Snapshot,
    Value,
};

const REQUIRED_UNVERIFIED: [&str; 5] = [
    "wcet",
    "stack_budget",
    "mmio_memory_ordering",
    "dma_aliasing",
    "interrupt_latency",
];

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-llvm-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create temp dir: {e}"),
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
            "valid fixture rejected: {}\nsource:\n{src}",
            serde_json::to_string(&d).unwrap()
        )
    })
}

fn id_of(snap: &Snapshot, module: &str, name: &str) -> String {
    snap.resolve(module, name)
        .unwrap_or_else(|| panic!("missing {module}.{name}"))
        .to_string()
}

fn sanitize_symbol(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn check_llvm_as(scratch: &Scratch, ir: &str, tag: &str) {
    let ll = scratch.path(&format!("{tag}.ll"));
    let bc = scratch.path(&format!("{tag}.bc"));
    fs::write(&ll, ir).expect("write .ll file");
    let out = Command::new("llvm-as")
        .args([ll.to_str().unwrap(), "-o", bc.to_str().unwrap()])
        .output()
        .expect("invoke llvm-as");
    assert!(
        out.status.success(),
        "llvm-as failed for {tag}:\nstderr: {}\n---IR---\n{ir}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn compile_llvm_harness(scratch: &Scratch, snap: &Snapshot, id: &str, tag: &str) -> PathBuf {
    let ir = emit_llvm_harness(snap, id).unwrap_or_else(|d| {
        panic!(
            "emit_llvm_harness failed for {tag}: {}",
            serde_json::to_string(&d).unwrap()
        )
    });
    check_llvm_as(scratch, &ir, &format!("{tag}_h"));
    let ll = scratch.path(&format!("{tag}_h.ll"));
    let bin = scratch.path(&format!("{tag}_llvm"));
    let out = Command::new("clang")
        .args([
            "-O1",
            "-Wno-override-module",
            ll.to_str().unwrap(),
            "-o",
            bin.to_str().unwrap(),
        ])
        .output()
        .expect("invoke clang on llvm harness");
    assert!(
        out.status.success(),
        "clang failed for {tag}:\nstderr: {}\n---IR---\n{ir}",
        String::from_utf8_lossy(&out.stderr)
    );
    bin
}

fn compile_c_harness(scratch: &Scratch, snap: &Snapshot, id: &str, tag: &str) -> PathBuf {
    let c_src = emit_c_harness(snap, id).unwrap_or_else(|d| {
        panic!(
            "emit_c_harness failed for {tag}: {}",
            serde_json::to_string(&d).unwrap()
        )
    });
    let c_path = scratch.path(&format!("{tag}.c"));
    let bin = scratch.path(&format!("{tag}_c"));
    fs::write(&c_path, &c_src).expect("write C harness");
    let out = Command::new("cc")
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-O1",
            c_path.to_str().unwrap(),
            "-o",
            bin.to_str().unwrap(),
        ])
        .output()
        .expect("invoke cc on C harness");
    assert!(
        out.status.success(),
        "cc failed for {tag}:\nstderr: {}\n---C---\n{c_src}",
        String::from_utf8_lossy(&out.stderr)
    );
    bin
}

fn run_bin(bin: &Path, args: &[String]) -> Output {
    Command::new(bin)
        .args(args)
        .output()
        .expect("run compiled harness")
}

fn val_cli(v: &Value) -> String {
    match v {
        Value::Int { value, .. } => value.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Unit => "()".into(),
        other => panic!("non-scalar CLI arg: {other:?}"),
    }
}

fn val_json(v: &Value) -> Json {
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
        other => panic!("unexpected composite return value: {other:?}"),
    }
}

fn parse_err_code(out: &Output, label: &str) -> String {
    let bytes = if !out.stderr.is_empty() {
        &out.stderr
    } else {
        &out.stdout
    };
    let j: Json = serde_json::from_slice(bytes).unwrap_or_else(|e| {
        panic!(
            "{label}: invalid fault JSON: {e}\nstderr={}\nstdout={}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        )
    });
    j["code"]
        .as_str()
        .unwrap_or_else(|| panic!("{label}: missing fault code in {j}"))
        .to_owned()
}

fn assert_llvm_vs_exec(bin: &Path, snap: &Snapshot, id: &str, args: &[Value], label: &str) {
    let cli: Vec<String> = args.iter().map(val_cli).collect();
    let ll = run_bin(bin, &cli);
    match execute(snap, id, args, 100_000) {
        Ok(exec) => {
            assert!(
                ll.status.success(),
                "{label}: execute ok ({:?}) but LLVM faulted: {}",
                exec.value,
                String::from_utf8_lossy(&ll.stderr)
            );
            let lj: Json = serde_json::from_slice(&ll.stdout).unwrap_or_else(|e| {
                panic!(
                    "{label}: invalid LLVM stdout JSON: {e}\n{}",
                    String::from_utf8_lossy(&ll.stdout)
                )
            });
            assert_eq!(lj["value"], val_json(&exec.value), "{label}: LLVM vs exec");
        }
        Err(fault) => {
            assert!(
                !ll.status.success(),
                "{label}: execute faulted ({}) but LLVM exited 0: {}",
                fault.code,
                String::from_utf8_lossy(&ll.stdout)
            );
            let lcode = parse_err_code(&ll, label);
            assert_eq!(lcode, fault.code, "{label}: LLVM fault code mismatch");
        }
    }
}

fn assert_three_way(
    c_bin: &Path,
    ll_bin: &Path,
    snap: &Snapshot,
    id: &str,
    args: &[Value],
    label: &str,
) {
    let cli: Vec<String> = args.iter().map(val_cli).collect();
    let c_out = run_bin(c_bin, &cli);
    let ll_out = run_bin(ll_bin, &cli);
    match execute(snap, id, args, 100_000) {
        Ok(exec) => {
            assert!(
                c_out.status.success(),
                "{label}: exec ok but C faulted: {}",
                String::from_utf8_lossy(&c_out.stderr)
            );
            assert!(
                ll_out.status.success(),
                "{label}: exec ok but LLVM faulted: {}",
                String::from_utf8_lossy(&ll_out.stderr)
            );
            let cj: Json = serde_json::from_slice(&c_out.stdout).expect("C JSON");
            let lj: Json = serde_json::from_slice(&ll_out.stdout).expect("LLVM JSON");
            let expected = val_json(&exec.value);
            assert_eq!(cj["value"], expected, "{label}: C vs exec");
            assert_eq!(lj["value"], expected, "{label}: LLVM vs exec");
            assert_eq!(ll_out.stdout, c_out.stdout, "{label}: LLVM vs C bytes");
        }
        Err(fault) => {
            assert!(!c_out.status.success(), "{label}: exec faulted but C ok");
            assert!(
                !ll_out.status.success(),
                "{label}: exec faulted but LLVM ok"
            );
            assert_eq!(
                parse_err_code(&c_out, &format!("{label}:c")),
                fault.code,
                "{label}: C fault code"
            );
            assert_eq!(
                parse_err_code(&ll_out, &format!("{label}:llvm")),
                fault.code,
                "{label}: LLVM fault code"
            );
        }
    }
}

#[test]
fn llvm_ir_validates_with_llvm_as_and_contains_native_intrinsics_and_constraints() {
    let scratch = Scratch::new();
    let examples = [
        ("w1", "adc_verified.vrn", "adc_verified.manifest.json", true),
        ("w2", "counter.vrn", "counter.manifest.json", true),
        ("w3", "w3_packet.vrn", "w3_packet.manifest.json", false),
        ("w4", "w4_window.vrn", "w4_window.manifest.json", true),
        ("w5", "w5_energy.vrn", "w5_energy.manifest.json", true),
        (
            "w6",
            "w6_fw_update.vrn",
            "w6_fw_update.manifest.json",
            false,
        ),
    ];

    for (tag, vrn, man, expect_overflow_intrinsic) in examples {
        let snap = load_example(vrn, man);
        let ir = emit_llvm(&snap).unwrap_or_else(|d| {
            panic!(
                "emit_llvm failed for {tag}: {}",
                serde_json::to_string(&d).unwrap()
            )
        });
        check_llvm_as(&scratch, &ir, tag);
        let lower = ir.to_ascii_lowercase();
        assert!(
            ir.contains(snap.hash()),
            "{tag}: IR missing snapshot_hash {}",
            snap.hash()
        );
        for term in REQUIRED_UNVERIFIED {
            assert!(
                lower.contains(term),
                "{tag}: IR missing unverified target constraint `{term}`"
            );
        }
        assert!(
            !ir.contains("__int128"),
            "{tag}: IR must not rely on __int128"
        );
        if expect_overflow_intrinsic {
            assert!(
                ir.contains("@llvm.") && ir.contains(".with.overflow."),
                "{tag}: IR missing native @llvm.*.with.overflow.* intrinsic"
            );
        }
    }
}

#[test]
fn three_way_differential_w1_and_w2_exhaustive() {
    let scratch = Scratch::new();

    // W1 ADC: link C driver against emit_llvm object for all 4,096 inputs + 4096 refinement fault.
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let adc_id = id_of(&adc, "metrology", "adc_to_mv");
    let adc_sym = format!("verent_fn_{}", sanitize_symbol(&adc_id));
    let adc_ir = emit_llvm(&adc).expect("emit_llvm W1");
    check_llvm_as(&scratch, &adc_ir, "w1_obj");
    let adc_obj = scratch.path("w1_obj.o");
    let adc_ll = scratch.path("w1_obj.ll");
    let out = Command::new("clang")
        .args([
            "-O1",
            "-Wno-override-module",
            "-c",
            adc_ll.to_str().unwrap(),
            "-o",
            adc_obj.to_str().unwrap(),
        ])
        .output()
        .expect("compile W1 object");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let w1_driver_c = format!(
        r#"#include <stdint.h>
#include <stdio.h>
extern uint32_t {adc_sym}(int32_t *fault_slot, uint16_t sample);
int main(void) {{
    for (uint32_t s = 0; s <= 4096; ++s) {{
        int32_t fault = 0;
        uint32_t r = {adc_sym}(&fault, (uint16_t)s);
        printf("%u %d %u\n", s, fault, r);
    }}
    return 0;
}}
"#
    );
    let w1_c = scratch.path("w1_driver.c");
    let w1_bin = scratch.path("w1_driver");
    fs::write(&w1_c, w1_driver_c).unwrap();
    let link = Command::new("clang")
        .args([
            "-O1",
            w1_c.to_str().unwrap(),
            adc_obj.to_str().unwrap(),
            "-o",
            w1_bin.to_str().unwrap(),
        ])
        .output()
        .expect("link W1 driver");
    assert!(
        link.status.success(),
        "{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let run = run_bin(&w1_bin, &[]);
    assert!(run.status.success());
    let lines: Vec<&str> = std::str::from_utf8(&run.stdout).unwrap().lines().collect();
    assert_eq!(lines.len(), 4097);
    for (idx, line) in lines.iter().enumerate() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let sample = idx as i128;
        let fault_code: i32 = parts[1].parse().unwrap();
        let ret_val: i128 = parts[2].parse().unwrap();
        let args = [Value::Int {
            ty: Primitive::U16,
            value: sample,
        }];
        match execute(&adc, &adc_id, &args, 100_000) {
            Ok(exec) => {
                assert_eq!(fault_code, 0, "w1 sample {sample} unexpectedly faulted");
                assert_eq!(
                    Value::Int {
                        ty: Primitive::U32,
                        value: ret_val
                    },
                    exec.value,
                    "w1 sample {sample}"
                );
            }
            Err(f) => {
                assert_eq!(f.code, "refinement", "w1 sample {sample}");
                assert_eq!(fault_code, 4, "w1 sample {sample} expected fault 4");
            }
        }
    }

    // Also compare emit_llvm_harness vs emit_c_harness on 0, 2048, 4095, 4096.
    let w1_c_h = compile_c_harness(&scratch, &adc, &adc_id, "w1_h");
    let w1_l_h = compile_llvm_harness(&scratch, &adc, &adc_id, "w1_h");
    for s in [0i128, 2048, 4095, 4096] {
        assert_three_way(
            &w1_c_h,
            &w1_l_h,
            &adc,
            &adc_id,
            &[Value::Int {
                ty: Primitive::U16,
                value: s,
            }],
            &format!("w1_h_{s}"),
        );
    }

    // W2 counter: link C driver against emit_llvm object for all 256x2 inputs + synthetic u8 overflow.
    let counter = load_example("counter.vrn", "counter.manifest.json");
    let sat_id = id_of(&counter, "sequence", "next_saturating");
    let wrap_id = id_of(&counter, "sequence", "next_wrapping");
    let sat_sym = format!("verent_fn_{}", sanitize_symbol(&sat_id));
    let wrap_sym = format!("verent_fn_{}", sanitize_symbol(&wrap_id));
    let c_ir = emit_llvm(&counter).expect("emit_llvm W2");
    check_llvm_as(&scratch, &c_ir, "w2_obj");
    let c_ll = scratch.path("w2_obj.ll");
    let c_obj = scratch.path("w2_obj.o");
    let out = Command::new("clang")
        .args([
            "-O1",
            "-Wno-override-module",
            "-c",
            c_ll.to_str().unwrap(),
            "-o",
            c_obj.to_str().unwrap(),
        ])
        .output()
        .expect("compile W2 object");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let add_snap = load_src("module m;\nfn inc(x: u8) -> u8 { return x + 1u8; }\n");
    let inc_id = id_of(&add_snap, "m", "inc");
    let inc_sym = format!("verent_fn_{}", sanitize_symbol(&inc_id));
    let inc_ir = emit_llvm(&add_snap).expect("emit_llvm inc");
    check_llvm_as(&scratch, &inc_ir, "w2_inc");
    let inc_ll = scratch.path("w2_inc.ll");
    let inc_obj = scratch.path("w2_inc.o");
    let out_inc = Command::new("clang")
        .args([
            "-O1",
            "-Wno-override-module",
            "-c",
            inc_ll.to_str().unwrap(),
            "-o",
            inc_obj.to_str().unwrap(),
        ])
        .output()
        .expect("compile inc object");
    assert!(
        out_inc.status.success(),
        "{}",
        String::from_utf8_lossy(&out_inc.stderr)
    );

    let w2_driver_c = format!(
        r#"#include <stdint.h>
#include <stdio.h>
extern uint8_t {sat_sym}(int32_t *fault_slot, uint8_t x);
extern uint8_t {wrap_sym}(int32_t *fault_slot, uint8_t x);
extern uint8_t {inc_sym}(int32_t *fault_slot, uint8_t x);
int main(void) {{
    for (uint32_t x = 0; x <= 255; ++x) {{
        int32_t f1 = 0, f2 = 0;
        uint8_t s = {sat_sym}(&f1, (uint8_t)x);
        uint8_t w = {wrap_sym}(&f2, (uint8_t)x);
        printf("%u %d %u %d %u\n", x, f1, s, f2, w);
    }}
    int32_t fo = 0;
    (void){inc_sym}(&fo, 255);
    printf("OVF %d\n", fo);
    return 0;
}}
"#
    );
    let w2_c = scratch.path("w2_driver.c");
    let w2_bin = scratch.path("w2_driver");
    fs::write(&w2_c, w2_driver_c).unwrap();
    let link2 = Command::new("clang")
        .args([
            "-O1",
            w2_c.to_str().unwrap(),
            c_obj.to_str().unwrap(),
            inc_obj.to_str().unwrap(),
            "-o",
            w2_bin.to_str().unwrap(),
        ])
        .output()
        .expect("link W2 driver");
    assert!(
        link2.status.success(),
        "{}",
        String::from_utf8_lossy(&link2.stderr)
    );
    let run2 = run_bin(&w2_bin, &[]);
    assert!(run2.status.success());
    let lines2: Vec<&str> = std::str::from_utf8(&run2.stdout).unwrap().lines().collect();
    assert_eq!(lines2.len(), 257);
    for x in 0i128..=255 {
        let p: Vec<&str> = lines2[x as usize].split_whitespace().collect();
        let arg = [Value::Int {
            ty: Primitive::U8,
            value: x,
        }];
        let exp_s = execute(&counter, &sat_id, &arg, 100_000).unwrap().value;
        let exp_w = execute(&counter, &wrap_id, &arg, 100_000).unwrap().value;
        assert_eq!(p[1], "0");
        assert_eq!(
            Value::Int {
                ty: Primitive::U8,
                value: p[2].parse().unwrap()
            },
            exp_s
        );
        assert_eq!(p[3], "0");
        assert_eq!(
            Value::Int {
                ty: Primitive::U8,
                value: p[4].parse().unwrap()
            },
            exp_w
        );
    }
    assert_eq!(lines2[256], "OVF 1");
}

#[test]
fn three_way_differential_w3_to_w6_and_l1() {
    let scratch = Scratch::new();

    // W3: packet.validate_and_unwrap
    let w3 = load_example("w3_packet.vrn", "w3_packet.manifest.json");
    let w3_id = id_of(&w3, "packet", "validate_and_unwrap");
    let w3_c = compile_c_harness(&scratch, &w3, &w3_id, "w3");
    let w3_l = compile_llvm_harness(&scratch, &w3, &w3_id, "w3");
    for (m, v, l) in [
        (4242, 1, 512),
        (4242, 1, 1),
        (4242, 1, 1024),
        (9999, 1, 512),
        (4242, 2, 512),
        (4242, 1, 0),
        (4242, 1, 1025),
    ] {
        assert_three_way(
            &w3_c,
            &w3_l,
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

    // W4: window_sum, window_avg, window_get (0..=3 ok, 4 out_of_bounds)
    let w4 = load_example("w4_window.vrn", "w4_window.manifest.json");
    for name in ["window_sum", "window_avg"] {
        let id = id_of(&w4, "window", name);
        let c_bin = compile_c_harness(&scratch, &w4, &id, name);
        let l_bin = compile_llvm_harness(&scratch, &w4, &id, name);
        for case in [
            [0i128, 0, 0, 0],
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
            assert_three_way(
                &c_bin,
                &l_bin,
                &w4,
                &id,
                &args,
                &format!("w4_{name}_{case:?}"),
            );
        }
    }
    let get_id = id_of(&w4, "window", "window_get");
    let get_c = compile_c_harness(&scratch, &w4, &get_id, "w4_get");
    let get_l = compile_llvm_harness(&scratch, &w4, &get_id, "w4_get");
    for idx in 0i128..=4 {
        let mut args: Vec<Value> = [10i128, 20, 30, 40]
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
        assert_three_way(
            &get_c,
            &get_l,
            &w4,
            &get_id,
            &args,
            &format!("w4_get_{idx}"),
        );
    }

    // W5: accumulate_saturating and is_overflow (u32 boundaries)
    let w5 = load_example("w5_energy.vrn", "w5_energy.manifest.json");
    let max_u32 = u32::MAX as i128;
    for name in ["accumulate_saturating", "is_overflow"] {
        let id = id_of(&w5, "energy", name);
        let c_bin = compile_c_harness(&scratch, &w5, &id, name);
        let l_bin = compile_llvm_harness(&scratch, &w5, &id, name);
        for (a, b) in [
            (100, 50),
            (max_u32, 0),
            (0, max_u32),
            (max_u32 - 5, 5),
            (max_u32 - 5, 6),
            (max_u32, 1),
        ] {
            assert_three_way(
                &c_bin,
                &l_bin,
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

    // W6: all 25 (state 0..=4, event 0..=4) pairs
    let w6 = load_example("w6_fw_update.vrn", "w6_fw_update.manifest.json");
    let w6_id = id_of(&w6, "fw_update", "step_code");
    let w6_c = compile_c_harness(&scratch, &w6, &w6_id, "w6");
    let w6_l = compile_llvm_harness(&scratch, &w6, &w6_id, "w6");
    for state in 0i128..=4 {
        for event in 0i128..=4 {
            assert_three_way(
                &w6_c,
                &w6_l,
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
fn llvm_arithmetic_and_loop_fault_parity_and_errors() {
    let scratch = Scratch::new();
    let snap = load_src(
        r#"
module f;

type Pair = record { a: u8, b: u8 };

fn div_i8(a: i8, b: i8) -> i8 {
    return a / b;
}

fn add_u64(a: u64, b: u64) -> u64 {
    return a + b;
}

fn sub_i64(a: i64, b: i64) -> i64 {
    return a - b;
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

fn take_pair(p: Pair) -> u8 {
    return p.a;
}
"#,
    );

    let div_id = id_of(&snap, "f", "div_i8");
    let div_bin = compile_llvm_harness(&scratch, &snap, &div_id, "div_i8");
    for (a, b, tag) in [
        (-128, -1, "i8_min_div_neg1"),
        (10, 0, "i8_div_zero"),
        (-7, 2, "i8_trunc_zero"),
    ] {
        assert_llvm_vs_exec(
            &div_bin,
            &snap,
            &div_id,
            &[
                Value::Int {
                    ty: Primitive::I8,
                    value: a,
                },
                Value::Int {
                    ty: Primitive::I8,
                    value: b,
                },
            ],
            tag,
        );
    }

    let u64_id = id_of(&snap, "f", "add_u64");
    let u64_bin = compile_llvm_harness(&scratch, &snap, &u64_id, "add_u64");
    assert_llvm_vs_exec(
        &u64_bin,
        &snap,
        &u64_id,
        &[
            Value::Int {
                ty: Primitive::U64,
                value: u64::MAX as i128,
            },
            Value::Int {
                ty: Primitive::U64,
                value: 1,
            },
        ],
        "u64_max_plus_1",
    );

    let i64_id = id_of(&snap, "f", "sub_i64");
    let i64_bin = compile_llvm_harness(&scratch, &snap, &i64_id, "sub_i64");
    assert_llvm_vs_exec(
        &i64_bin,
        &snap,
        &i64_id,
        &[
            Value::Int {
                ty: Primitive::I64,
                value: i64::MIN as i128,
            },
            Value::Int {
                ty: Primitive::I64,
                value: 1,
            },
        ],
        "i64_min_minus_1",
    );

    let narrow_id = id_of(&snap, "f", "narrow_u8");
    let narrow_bin = compile_llvm_harness(&scratch, &snap, &narrow_id, "narrow_u8");
    for (x, tag) in [(300i128, "convert_300"), (255, "convert_255")] {
        assert_llvm_vs_exec(
            &narrow_bin,
            &snap,
            &narrow_id,
            &[Value::Int {
                ty: Primitive::U16,
                value: x,
            }],
            tag,
        );
    }

    let inv_id = id_of(&snap, "f", "bad_inv");
    let inv_bin = compile_llvm_harness(&scratch, &snap, &inv_id, "bad_inv");
    assert_llvm_vs_exec(
        &inv_bin,
        &snap,
        &inv_id,
        &[Value::Int {
            ty: Primitive::U32,
            value: 3,
        }],
        "loop_invariant_fault",
    );

    let loop_id = id_of(&snap, "f", "range_loop");
    let loop_bin = compile_llvm_harness(&scratch, &snap, &loop_id, "range_loop");
    for (s, e, tag) in [(5i128, 4, "loop_reversed"), (0, 1025, "loop_over_1024")] {
        assert_llvm_vs_exec(
            &loop_bin,
            &snap,
            &loop_id,
            &[
                Value::Int {
                    ty: Primitive::U32,
                    value: s,
                },
                Value::Int {
                    ty: Primitive::U32,
                    value: e,
                },
            ],
            tag,
        );
    }

    // L1 composite parameter rejected with `unsupported`.
    let pair_id = id_of(&snap, "f", "take_pair");
    let err_l1 = emit_llvm_harness(&snap, &pair_id).expect_err("composite param unsupported");
    assert_eq!(err_l1.code, "unsupported", "{err_l1:?}");

    // Unknown function rejected with `unknown_reference`.
    let err_unk = emit_llvm_harness(&snap, "f.missing").expect_err("unknown fn must fail");
    assert_eq!(err_unk.code, "unknown_reference", "{err_unk:?}");
}

#[test]
fn cli_verent_emit_llvm_and_harness() {
    let scratch = Scratch::new();
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let adc_id = id_of(&adc, "metrology", "adc_to_mv");
    let snap_path = scratch.path("adc.json");
    fs::write(&snap_path, adc.canonical_json()).unwrap();

    // 1. `verent emit-llvm SNAPSHOT.json` passes `llvm-as`.
    let mod_out = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(["emit-llvm", snap_path.to_str().unwrap()])
        .output()
        .expect("run verent emit-llvm");
    assert_eq!(
        mod_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&mod_out.stderr)
    );
    assert!(mod_out.stderr.is_empty());
    let mod_ir = String::from_utf8(mod_out.stdout).expect("UTF-8 LLVM IR");
    check_llvm_as(&scratch, &mod_ir, "cli_mod");

    // 2. `verent emit-llvm --harness metrology.adc_to_mv` compiles with clang and matches emit_c_harness.
    let h_out = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "emit-llvm",
            snap_path.to_str().unwrap(),
            "--harness",
            "metrology.adc_to_mv",
        ])
        .output()
        .expect("run verent emit-llvm --harness");
    assert_eq!(
        h_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&h_out.stderr)
    );
    assert!(h_out.stderr.is_empty());
    let h_ll = scratch.path("cli_h.ll");
    let h_bin = scratch.path("cli_h_llvm");
    fs::write(&h_ll, &h_out.stdout).unwrap();
    let clang = Command::new("clang")
        .args([
            "-O1",
            "-Wno-override-module",
            h_ll.to_str().unwrap(),
            "-o",
            h_bin.to_str().unwrap(),
        ])
        .output()
        .expect("compile CLI llvm harness");
    assert!(
        clang.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&clang.stderr)
    );

    let c_bin = compile_c_harness(&scratch, &adc, &adc_id, "cli_h");
    let l_ok = run_bin(&h_bin, &["4095".into()]);
    let c_ok = run_bin(&c_bin, &["4095".into()]);
    assert_eq!(l_ok.status.code(), Some(0));
    assert_eq!(c_ok.status.code(), Some(0));
    assert_eq!(
        l_ok.stdout, c_ok.stdout,
        "LLVM CLI harness stdout must match C11 harness byte-for-byte"
    );

    let l_fault = run_bin(&h_bin, &["4096".into()]);
    let c_fault = run_bin(&c_bin, &["4096".into()]);
    assert_eq!(l_fault.status.code(), Some(1));
    assert_eq!(c_fault.status.code(), Some(1));
    assert_eq!(
        parse_err_code(&l_fault, "cli_llvm_4096"),
        parse_err_code(&c_fault, "cli_c_4096")
    );
    assert_eq!(parse_err_code(&l_fault, "cli_llvm_4096"), "refinement");
}
