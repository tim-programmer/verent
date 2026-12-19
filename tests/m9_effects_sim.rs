//! Independent M9 effects/ownership checking, W10 ring-buffer, and simulated metrology pilot
//! tests. Expectations derive strictly from `docs/SPECIFICATION.md` §17 and D034 (no `src/` reads).

use serde_json::Value as Json;
use std::fs;
use std::path::Path;
use std::process::Command;
use verent::{
    check_effects, import_source, run_metrology_pilot, EffectKind, FunctionEffects, OverflowPolicy,
    OwnershipMode, RingBuffer, Snapshot,
};

const REQUIRED_UNVERIFIED: [&str; 5] = [
    "wcet",
    "stack_budget",
    "mmio_memory_ordering",
    "dma_aliasing",
    "interrupt_latency",
];

fn load_example(vrn: &str, manifest: &str) -> Snapshot {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let src = fs::read_to_string(dir.join(vrn)).expect("read example vrn");
    let man = fs::read(dir.join(manifest)).expect("read example manifest");
    import_source(&src, Some(&man)).expect("import example snapshot")
}

fn load_src(src: &str) -> Snapshot {
    import_source(src, None).unwrap_or_else(|d| {
        panic!(
            "valid M9 fixture rejected: {}\nsource:\n{src}",
            serde_json::to_string(&d).unwrap()
        )
    })
}

fn fn_id(snap: &Snapshot, module: &str, name: &str) -> String {
    snap.resolve(module, name)
        .unwrap_or_else(|| panic!("missing {module}.{name}"))
        .to_string()
}

fn own(snap: &Snapshot, id: &str, modes: &[OwnershipMode]) -> Vec<(String, OwnershipMode)> {
    let f = snap
        .program()
        .functions
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("missing function {id}"));
    assert_eq!(f.params.len(), modes.len(), "param count mismatch for {id}");
    f.params
        .iter()
        .zip(modes)
        .map(|(p, m)| (p.id.clone(), *m))
        .collect()
}

fn assert_unverified_constraints(value: &Json, label: &str) {
    let constraints = value["unverified_target_constraints"]
        .as_array()
        .unwrap_or_else(|| panic!("{label}: missing unverified_target_constraints array: {value}"));
    let rendered = serde_json::to_string(constraints).unwrap();
    let lower = rendered.to_ascii_lowercase();
    for name in REQUIRED_UNVERIFIED {
        assert!(
            lower.contains(name),
            "{label}: missing unverified constraint `{name}` in {rendered}"
        );
    }
    assert!(
        lower.contains("unknown") || lower.contains("unverified"),
        "{label}: constraints must be marked UNKNOWN/UNVERIFIED: {rendered}"
    );
}

#[test]
fn check_effects_propagates_transitively_and_rejects_undeclared_forbidden_and_aliases() {
    let chain_src = r#"
module sys;

fn leaf(a: u8) -> u8 {
    return a;
}

fn mid(a: u8) -> u8 {
    return leaf(a);
}

fn isr(a: u8) -> u8 {
    return mid(a);
}
"#;
    let snap = load_src(chain_src);
    let leaf = fn_id(&snap, "sys", "leaf");
    let mid = fn_id(&snap, "sys", "mid");
    let isr = fn_id(&snap, "sys", "isr");

    // 1. Clean direct and transitive propagation across 3-function chain.
    let ok_profiles = vec![
        FunctionEffects {
            function: leaf.clone(),
            effects: vec![EffectKind::ReadRegister("ADC_DR".into())],
            forbids: vec![],
            params_ownership: own(&snap, &leaf, &[OwnershipMode::Owned]),
        },
        FunctionEffects {
            function: mid.clone(),
            effects: vec![EffectKind::ReadRegister("ADC_DR".into())],
            forbids: vec![],
            params_ownership: own(&snap, &mid, &[OwnershipMode::Owned]),
        },
        FunctionEffects {
            function: isr.clone(),
            effects: vec![
                EffectKind::ReadRegister("ADC_DR".into()),
                EffectKind::WriteQueue("mv_out".into()),
            ],
            forbids: vec![EffectKind::Allocate, EffectKind::Block, EffectKind::Sleep],
            params_ownership: own(&snap, &isr, &[OwnershipMode::Owned]),
        },
    ];
    let report = check_effects(&snap, &ok_profiles).expect("clean transitive effects");
    let rep_json = serde_json::to_value(&report).expect("serialize EffectReport");
    assert_unverified_constraints(&rep_json, "clean_effects");

    // 2. Undeclared transitive effect rejected (`undeclared_effect`).
    let undeclared = vec![
        FunctionEffects {
            function: leaf.clone(),
            effects: vec![EffectKind::WriteRegister("LED".into())],
            forbids: vec![],
            params_ownership: own(&snap, &leaf, &[OwnershipMode::Owned]),
        },
        FunctionEffects {
            function: mid.clone(),
            effects: vec![],
            forbids: vec![],
            params_ownership: own(&snap, &mid, &[OwnershipMode::Owned]),
        },
        FunctionEffects {
            function: isr.clone(),
            effects: vec![],
            forbids: vec![],
            params_ownership: own(&snap, &isr, &[OwnershipMode::Owned]),
        },
    ];
    let err_undec = check_effects(&snap, &undeclared).expect_err("undeclared transitive effect");
    assert_eq!(err_undec.code, "undeclared_effect");

    // 3. Direct forbidden effect rejected (`forbidden_effect`).
    let direct_forbid = vec![FunctionEffects {
        function: leaf.clone(),
        effects: vec![EffectKind::Allocate],
        forbids: vec![EffectKind::Allocate],
        params_ownership: own(&snap, &leaf, &[OwnershipMode::Owned]),
    }];
    let err_direct = check_effects(&snap, &direct_forbid).expect_err("direct forbidden effect");
    assert_eq!(err_direct.code, "forbidden_effect");

    // 4. Transitive forbidden effects (`Allocate`, `Block`, `Sleep`) rejected (`forbidden_effect`).
    for forbidden in [EffectKind::Allocate, EffectKind::Block, EffectKind::Sleep] {
        let trans_forbid = vec![
            FunctionEffects {
                function: leaf.clone(),
                effects: vec![forbidden.clone()],
                forbids: vec![],
                params_ownership: own(&snap, &leaf, &[OwnershipMode::Owned]),
            },
            FunctionEffects {
                function: mid.clone(),
                effects: vec![forbidden.clone()],
                forbids: vec![],
                params_ownership: own(&snap, &mid, &[OwnershipMode::Owned]),
            },
            FunctionEffects {
                function: isr.clone(),
                effects: vec![forbidden.clone()],
                forbids: vec![forbidden.clone()],
                params_ownership: own(&snap, &isr, &[OwnershipMode::Owned]),
            },
        ];
        let err_trans =
            check_effects(&snap, &trans_forbid).expect_err("transitive forbidden effect");
        assert_eq!(err_trans.code, "forbidden_effect", "{forbidden:?}");
    }

    // 5. Mutable borrow aliasing checks at call site.
    let borrow_src = r#"
module b;

fn pair(x: u8, y: u8) -> u8 {
    return x + y;
}

fn call_same(a: u8) -> u8 {
    return pair(a, a);
}

fn call_distinct(a: u8, b: u8) -> u8 {
    return pair(a, b);
}
"#;
    let bsnap = load_src(borrow_src);
    let pair = fn_id(&bsnap, "b", "pair");
    let call_same = fn_id(&bsnap, "b", "call_same");
    let call_distinct = fn_id(&bsnap, "b", "call_distinct");

    for modes in [
        vec![OwnershipMode::BorrowMut, OwnershipMode::BorrowMut],
        vec![OwnershipMode::BorrowMut, OwnershipMode::BorrowShared],
        vec![OwnershipMode::BorrowShared, OwnershipMode::BorrowMut],
    ] {
        let profiles = vec![
            FunctionEffects {
                function: pair.clone(),
                effects: vec![],
                forbids: vec![],
                params_ownership: own(&bsnap, &pair, &modes),
            },
            FunctionEffects {
                function: call_same.clone(),
                effects: vec![],
                forbids: vec![],
                params_ownership: own(&bsnap, &call_same, &[OwnershipMode::BorrowMut]),
            },
            FunctionEffects {
                function: call_distinct.clone(),
                effects: vec![],
                forbids: vec![],
                params_ownership: own(
                    &bsnap,
                    &call_distinct,
                    &[OwnershipMode::BorrowMut, OwnershipMode::BorrowMut],
                ),
            },
        ];
        let err = check_effects(&bsnap, &profiles).expect_err("aliased borrow must fail");
        assert_eq!(err.code, "borrow_alias", "{modes:?}");
    }

    // Two distinct locals with (BorrowMut, BorrowMut) pass (isolated without `call_same`).
    let distinct_src = r#"
module b;

fn pair(x: u8, y: u8) -> u8 {
    return x + y;
}

fn call_distinct(a: u8, b: u8) -> u8 {
    return pair(a, b);
}
"#;
    let dsnap = load_src(distinct_src);
    let dpair = fn_id(&dsnap, "b", "pair");
    let dcall = fn_id(&dsnap, "b", "call_distinct");
    let distinct_mut_ok = vec![
        FunctionEffects {
            function: dpair.clone(),
            effects: vec![],
            forbids: vec![],
            params_ownership: own(
                &dsnap,
                &dpair,
                &[OwnershipMode::BorrowMut, OwnershipMode::BorrowMut],
            ),
        },
        FunctionEffects {
            function: dcall.clone(),
            effects: vec![],
            forbids: vec![],
            params_ownership: own(
                &dsnap,
                &dcall,
                &[OwnershipMode::BorrowMut, OwnershipMode::BorrowMut],
            ),
        },
    ];
    let dm_rep =
        check_effects(&dsnap, &distinct_mut_ok).expect("distinct mutable borrows are allowed");
    assert_unverified_constraints(&serde_json::to_value(dm_rep).unwrap(), "distinct_mut_ok");

    // Same local with (BorrowShared, BorrowShared) passes.
    let shared_ok = vec![
        FunctionEffects {
            function: pair.clone(),
            effects: vec![],
            forbids: vec![],
            params_ownership: own(
                &bsnap,
                &pair,
                &[OwnershipMode::BorrowShared, OwnershipMode::BorrowShared],
            ),
        },
        FunctionEffects {
            function: call_same.clone(),
            effects: vec![],
            forbids: vec![],
            params_ownership: own(&bsnap, &call_same, &[OwnershipMode::BorrowShared]),
        },
        FunctionEffects {
            function: call_distinct.clone(),
            effects: vec![],
            forbids: vec![],
            params_ownership: own(
                &bsnap,
                &call_distinct,
                &[OwnershipMode::BorrowShared, OwnershipMode::BorrowShared],
            ),
        },
    ];
    let ok_rep = check_effects(&bsnap, &shared_ok).expect("shared aliasing is allowed");
    assert_unverified_constraints(&serde_json::to_value(ok_rep).unwrap(), "shared_ok");
}

#[test]
fn ring_buffer_fifo_wrap_around_and_metrology_pilot_handle_fault_injection() {
    // Deterministic W10 RingBuffer<u32> capacity 8 FIFO + wrap-around (DropOldest & RejectWhenFull).
    let mut rb_drop: RingBuffer<u32> = RingBuffer::new(8, OverflowPolicy::DropOldest);
    assert_eq!(rb_drop.capacity(), 8);
    assert_eq!(rb_drop.len(), 0);
    assert!(rb_drop.is_empty());
    for v in 1..=8u32 {
        assert!(rb_drop.push(v));
    }
    assert_eq!(rb_drop.len(), 8);
    assert!(rb_drop.is_full());
    assert_eq!(rb_drop.dropped(), 0);
    assert!(rb_drop.push(9));
    assert!(rb_drop.push(10));
    assert_eq!(rb_drop.len(), 8);
    assert_eq!(rb_drop.dropped(), 2);
    assert_eq!(rb_drop.as_slice_ordered(), vec![3, 4, 5, 6, 7, 8, 9, 10]);
    let drained: Vec<u32> = (0..8).filter_map(|_| rb_drop.pop()).collect();
    assert_eq!(drained, vec![3, 4, 5, 6, 7, 8, 9, 10]);
    assert!(rb_drop.pop().is_none());
    assert!(rb_drop.is_empty());

    let mut rb_rej: RingBuffer<u32> = RingBuffer::new(8, OverflowPolicy::RejectWhenFull);
    for v in 1..=8u32 {
        assert!(rb_rej.push(v));
    }
    assert!(rb_rej.is_full());
    assert!(
        !rb_rej.push(9),
        "full RejectWhenFull buffer must return false"
    );
    assert_eq!(rb_rej.dropped(), 1);
    assert_eq!(rb_rej.as_slice_ordered(), vec![1, 2, 3, 4, 5, 6, 7, 8]);

    // Simulated metrology pilot on `examples/adc_verified.vrn` with > capacity samples and 4096 fault.
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let waveform = vec![0i128, 1, 2, 512, 1024, 2047, 2048, 3072, 4094, 4095, 4096];
    let pilot_a = run_metrology_pilot(&adc, &waveform, 8).expect("pilot run A");
    let pilot_b = run_metrology_pilot(&adc, &waveform, 8).expect("pilot run B");
    let json_a = serde_json::to_value(pilot_a).expect("serialize PilotReport A");
    let json_b = serde_json::to_value(pilot_b).expect("serialize PilotReport B");
    assert_eq!(json_a, json_b, "metrology pilot must be deterministic");
    assert_unverified_constraints(&json_a, "metrology_pilot");

    let rendered = json_a.to_string();
    assert!(
        rendered.contains("refinement"),
        "missing 4096 refinement fault: {rendered}"
    );
    assert!(
        rendered.contains("3300"),
        "missing 4095 -> 3300 output: {rendered}"
    );
}

#[test]
fn cli_demo_m9_pilot_succeeds_deterministically_and_reports_fault_and_constraints() {
    let out_a = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(["demo", "m9-pilot"])
        .output()
        .expect("run demo m9-pilot A");
    let out_b = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(["demo", "m9-pilot"])
        .output()
        .expect("run demo m9-pilot B");

    assert_eq!(
        out_a.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert!(out_a.stderr.is_empty());
    assert_eq!(
        out_a.stdout, out_b.stdout,
        "demo m9-pilot must be deterministic"
    );

    let text = String::from_utf8(out_a.stdout).expect("UTF-8 stdout");
    let lower = text.to_ascii_lowercase();
    assert!(text.contains("3300"), "missing 3300 mV output:\n{text}");
    assert!(
        text.contains("4096"),
        "missing 4096 fault injection:\n{text}"
    );
    assert!(
        lower.contains("refinement"),
        "missing refinement fault:\n{text}"
    );
    for name in REQUIRED_UNVERIFIED {
        assert!(
            lower.contains(name),
            "missing unverified constraint `{name}`:\n{text}"
        );
    }
}
