//! Independent M4 verifier, obligation, vacuity, counterexample-replay, stale-evidence,
//! and SMT-LIB 2 adapter tests. Expectations derive from `docs/SPECIFICATION.md` §12 and D021.

use std::fs;
use std::path::Path;
use std::time::Instant;
use verent::{
    check_evidence, emit_smt2, import_source, replay_counterexample, verify_function,
    Counterexample, Evidence, ObligationKind, Primitive, Snapshot, SolverOption, Status, Value,
    VerifyOptions, VerifyReport,
};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::atomic::{AtomicUsize, Ordering};

fn source(text: &str) -> Snapshot {
    import_source(text, None).unwrap_or_else(|diag| {
        panic!(
            "valid M4 verifier fixture rejected: {}\nsource:\n{text}",
            serde_json::to_string(&diag).unwrap()
        )
    })
}

fn example_snapshot(vrn: &str, manifest: &str) -> Snapshot {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let text = fs::read_to_string(root.join(vrn)).expect("read example source");
    let manifest_bytes = fs::read(root.join(manifest)).expect("read example manifest");
    import_source(&text, Some(&manifest_bytes)).expect("import example snapshot")
}

fn built_in_options(max_exact_domain: u64) -> VerifyOptions {
    VerifyOptions {
        solver: SolverOption::BuiltInOnly,
        max_exact_domain,
        ..VerifyOptions::default()
    }
}

fn fn_id(snapshot: &Snapshot, module: &str, name: &str) -> String {
    snapshot
        .resolve(module, name)
        .unwrap_or_else(|| panic!("missing function {module}.{name}"))
        .to_string()
}

fn obligation<'a>(report: &'a VerifyReport, id: &str) -> &'a Evidence {
    report
        .obligations
        .iter()
        .find(|item| item.id == id)
        .unwrap_or_else(|| {
            let ids: Vec<&str> = report.obligations.iter().map(|o| o.id.as_str()).collect();
            panic!("missing obligation {id}; present: {ids:?}");
        })
}

fn is_lower_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn verify_built_in(snapshot: &Snapshot, module: &str, name: &str) -> (String, VerifyReport) {
    let id = fn_id(snapshot, module, name);
    let opts = built_in_options(65_536);
    let report = verify_function(snapshot, &id, &opts).unwrap_or_else(|diag| {
        panic!(
            "verify_function failed for {module}.{name}: {}",
            serde_json::to_string(&diag).unwrap()
        )
    });
    (id, report)
}

fn smt_parens_balanced(smt: &str) -> bool {
    let mut depth: i64 = 0;
    let mut in_string = false;
    let mut in_comment = false;
    let mut prev_escape = false;
    for ch in smt.chars() {
        if in_comment {
            if ch == '\n' {
                in_comment = false;
            }
            continue;
        }
        if in_string {
            if prev_escape {
                prev_escape = false;
            } else if ch == '\\' {
                prev_escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            ';' => in_comment = true,
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0 && !in_string
}

const ADC_VERIFIED_INLINE: &str = r#"
module metrology;

type Adc12 = u16 where 0 <= value <= 4095;

fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures sample == 0u16 ==> result == 0u32
    ensures sample == 4095u16 ==> result == 3300u32
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}
"#;

const ADC_CONST_ZERO_INLINE: &str = r#"
module metrology;

type Adc12 = u16 where 0 <= value <= 4095;

fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures sample == 0u16 ==> result == 0u32
    ensures sample == 4095u16 ==> result == 3300u32
{
    return 0u32;
}
"#;

#[test]
fn adc_verified_example_and_inline_are_completely_verified_and_non_vacuous() {
    let example = example_snapshot("adc_verified.vrn", "adc_verified.manifest.json");
    let (_, ex_report) = verify_built_in(&example, "metrology", "adc_to_mv");
    assert!(!ex_report.obligations.is_empty());
    for ev in &ex_report.obligations {
        assert_eq!(ev.schema, 1);
        assert_eq!(ev.status, Status::Verified, "obligation failed: {ev:?}");
        assert!(!ev.vacuous, "obligation unexpectedly vacuous: {ev:?}");
        assert_eq!(ev.verifier, "verent-exact:1");
        assert_eq!(ev.snapshot_hash, example.hash());
        assert_eq!(
            Some(ev.entity_revision.as_str()),
            example.revision(&ev.function)
        );
        assert!(
            is_lower_hex_64(&ev.formula_hash),
            "invalid formula_hash: {}",
            ev.formula_hash
        );
    }

    let snap = source(ADC_VERIFIED_INLINE);
    let (id, report) = verify_built_in(&snap, "metrology", "adc_to_mv");
    let (_, repeat) = verify_built_in(&snap, "metrology", "adc_to_mv");

    let expected_obligations = [
        (
            format!("{id}:precondition_sat"),
            ObligationKind::PreconditionSat,
            None,
        ),
        (format!("{id}:safety"), ObligationKind::Safety, None),
        (
            format!("{id}:ensures:0:safety"),
            ObligationKind::PredicateSafety,
            Some(0),
        ),
        (
            format!("{id}:ensures:1:safety"),
            ObligationKind::PredicateSafety,
            Some(1),
        ),
        (
            format!("{id}:ensures:2:safety"),
            ObligationKind::PredicateSafety,
            Some(2),
        ),
        (
            format!("{id}:ensures:0"),
            ObligationKind::Postcondition,
            Some(0),
        ),
        (
            format!("{id}:ensures:1"),
            ObligationKind::Postcondition,
            Some(1),
        ),
        (
            format!("{id}:ensures:2"),
            ObligationKind::Postcondition,
            Some(2),
        ),
    ];

    assert_eq!(report.obligations.len(), expected_obligations.len());
    for (ob_id, kind, index) in expected_obligations {
        let ev = obligation(&report, &ob_id);
        assert_eq!(ev.kind, kind, "{ob_id}");
        assert_eq!(ev.index, index, "{ob_id}");
        assert_eq!(ev.status, Status::Verified, "{ob_id}: {ev:?}");
        assert!(!ev.vacuous, "{ob_id}: {ev:?}");
        assert_eq!(ev.verifier, "verent-exact:1");
        assert!(ev.counterexample.is_none(), "{ob_id}");
        assert_eq!(ev.formula_hash, obligation(&repeat, &ob_id).formula_hash);
    }
}

#[test]
fn constant_zero_adc_is_disproved_with_replayed_endpoint_counterexample() {
    let snap = source(ADC_CONST_ZERO_INLINE);
    let (id, report) = verify_built_in(&snap, "metrology", "adc_to_mv");

    assert_eq!(
        obligation(&report, &format!("{id}:precondition_sat")).status,
        Status::Verified
    );
    assert_eq!(
        obligation(&report, &format!("{id}:safety")).status,
        Status::Verified
    );
    assert_eq!(
        obligation(&report, &format!("{id}:ensures:0")).status,
        Status::Verified
    );
    assert_eq!(
        obligation(&report, &format!("{id}:ensures:1")).status,
        Status::Verified
    );

    let failed = obligation(&report, &format!("{id}:ensures:2"));
    assert_eq!(failed.kind, ObligationKind::Postcondition);
    assert_eq!(failed.status, Status::Disproved);
    assert!(!failed.vacuous);
    let ce = failed
        .counterexample
        .as_ref()
        .expect("DISPROVED postcondition must carry counterexample");
    assert_eq!(ce.function, id);
    assert_eq!(
        ce.args,
        vec![Value::Int {
            ty: Primitive::U16,
            value: 4095,
        }]
    );
    assert_eq!(
        ce.observed,
        Some(Value::Int {
            ty: Primitive::U32,
            value: 0,
        })
    );
    assert!(ce.fault.is_none());
    assert!(ce.replayed);
    assert!(replay_counterexample(&snap, ce).expect("replay"));

    // Non-failing sample (0 -> 0 satisfies `sample == 4095 ==> result == 3300`) must not replay.
    let non_failing = Counterexample {
        function: id.clone(),
        args: vec![Value::Int {
            ty: Primitive::U16,
            value: 0,
        }],
        observed: Some(Value::Int {
            ty: Primitive::U32,
            value: 0,
        }),
        fault: None,
        expected: ce.expected.clone(),
        replayed: false,
    };
    assert!(!replay_counterexample(&snap, &non_failing).expect("replay non-failing"));

    // Wrong observed value at sample 4095 must not replay.
    let wrong_observed = Counterexample {
        function: id.clone(),
        args: vec![Value::Int {
            ty: Primitive::U16,
            value: 4095,
        }],
        observed: Some(Value::Int {
            ty: Primitive::U32,
            value: 3300,
        }),
        fault: None,
        expected: ce.expected.clone(),
        replayed: false,
    };
    assert!(!replay_counterexample(&snap, &wrong_observed).expect("replay wrong observed"));

    // Outside-refinement input must not replay as a valid failure of the contract.
    let out_of_domain = Counterexample {
        function: id,
        args: vec![Value::Int {
            ty: Primitive::U16,
            value: 4096,
        }],
        observed: Some(Value::Int {
            ty: Primitive::U32,
            value: 0,
        }),
        fault: None,
        expected: ce.expected.clone(),
        replayed: false,
    };
    assert!(!replay_counterexample(&snap, &out_of_domain).unwrap_or(false));
}

#[test]
fn safety_faults_are_disproved_and_replayed_while_guarded_versions_verify() {
    let cases = [
        (
            "u8_overflow",
            "module m;\nfn f(x: u8) -> u8 { return x + 1u8; }\n",
            "overflow",
        ),
        (
            "i8_min_div_neg_one",
            "module m;\nfn f(x: i8) -> i8 { return x / -1i8; }\n",
            "overflow",
        ),
        (
            "u8_div_by_zero",
            "module m;\nfn f(x: u8) -> u8 { return 10u8 / x; }\n",
            "division_by_zero",
        ),
        (
            "narrowing_conversion",
            "module m;\nfn f(x: u16) -> u8 { return convert<u8>(x); }\n",
            "conversion",
        ),
        (
            "return_refinement",
            "module m;\ntype Pct = u8 where 0 <= value <= 100;\nfn f(x: u8) -> Pct { return x; }\n",
            "refinement",
        ),
        (
            "let_refinement",
            "module m;\ntype Small = u8 where 0 <= value <= 10;\nfn f(x: u8) -> u8 { let y: Small = x; return y; }\n",
            "refinement",
        ),
        (
            "callee_refinement",
            "module m;\ntype Small = u8 where 0 <= value <= 10;\nfn g(y: Small) -> u8 { return y; }\nfn f(x: u8) -> u8 { return g(x); }\n",
            "refinement",
        ),
    ];

    for (label, src, expected_fault) in cases {
        let snap = source(src);
        let (id, report) = verify_built_in(&snap, "m", "f");
        let safety = obligation(&report, &format!("{id}:safety"));
        assert_eq!(safety.status, Status::Disproved, "{label}: {safety:?}");
        assert!(!safety.vacuous, "{label}");
        let ce = safety
            .counterexample
            .as_ref()
            .unwrap_or_else(|| panic!("{label}: missing counterexample"));
        assert!(ce.observed.is_none(), "{label}: {ce:?}");
        let fault = ce
            .fault
            .as_ref()
            .unwrap_or_else(|| panic!("{label}: missing fault"));
        assert_eq!(fault.code, expected_fault, "{label}: {fault:?}");
        assert!(ce.replayed, "{label}: {ce:?}");
        assert!(replay_counterexample(&snap, ce).expect(label), "{label}");
    }

    // Callee precondition violation MUST NOT be falsely marked VERIFIED.
    let callee_pre = source(
        "module m;\nfn g(y: u8) -> u8 requires y < 10u8 { return y; }\nfn f(x: u8) -> u8 { return g(x); }\n",
    );
    let (caller_id, caller_report) = verify_built_in(&callee_pre, "m", "f");
    let caller_safety = obligation(&caller_report, &format!("{caller_id}:safety"));
    assert_ne!(
        caller_safety.status,
        Status::Verified,
        "calling callee without satisfying callee requires must not verify: {caller_safety:?}"
    );

    // Guarded versions verify cleanly.
    for (label, src) in [
        (
            "guarded_inc",
            "module m;\nfn f(x: u8) -> u8 requires x < 255u8 { return x + 1u8; }\n",
        ),
        (
            "guarded_div",
            "module m;\nfn f(x: u8) -> u8 requires x != 0u8 { return 10u8 / x; }\n",
        ),
        (
            "guarded_callee_pre",
            "module m;\nfn g(y: u8) -> u8 requires y < 10u8 { return y; }\nfn f(x: u8) -> u8 requires x < 10u8 { return g(x); }\n",
        ),
    ] {
        let snap = source(src);
        let (_, report) = verify_built_in(&snap, "m", "f");
        for ev in &report.obligations {
            assert_eq!(ev.status, Status::Verified, "{label}: {ev:?}");
            assert!(!ev.vacuous, "{label}: {ev:?}");
        }
    }
}

#[test]
fn predicate_safety_and_short_circuit_semantics_match_spec() {
    // §12.1: `implies` means short-circuit `!left || right`.
    // Safe short-circuit forms MUST verify.
    for (label, src, ob_suffix) in [
        (
            "implies_nonzero_guards_div",
            "module m;\nfn f(x: u8) -> u8 requires x != 0u8 ==> 1u8 / x == 0u8 { return x; }\n",
            "requires:0:safety",
        ),
        (
            "negated_eq_implies_guards_div",
            "module m;\nfn f(x: u8) -> u8 requires !(x == 0u8) ==> 1u8 / x == 0u8 { return x; }\n",
            "requires:0:safety",
        ),
        (
            "or_eq_zero_short_circuits_div",
            "module m;\nfn f(x: u8) -> u8 requires x == 0u8 || 1u8 / x == 0u8 { return x; }\n",
            "requires:0:safety",
        ),
        (
            "and_nonzero_short_circuits_div",
            "module m;\nfn f(x: u8) -> u8 requires x != 0u8 && 1u8 / x == 0u8 { return x; }\n",
            "requires:0:safety",
        ),
        (
            "preceding_requires_guards_later_requires",
            "module m;\nfn f(x: u8) -> u8 requires x != 0u8 requires 1u8 / x == 0u8 { return x; }\n",
            "requires:1:safety",
        ),
        (
            "ensures_implies_nonzero_guards_div",
            "module m;\nfn f(x: u8) -> u8 ensures result != 0u8 ==> 1u8 / result == 0u8 || true { return x; }\n",
            "ensures:0:safety",
        ),
    ] {
        let snap = source(src);
        let (id, report) = verify_built_in(&snap, "m", "f");
        let ev = obligation(&report, &format!("{id}:{ob_suffix}"));
        assert_eq!(ev.kind, ObligationKind::PredicateSafety, "{label}");
        assert_eq!(ev.status, Status::Verified, "{label}: {ev:?}");
    }

    // Unsafe forms (including `x == 0 ==> 1 / x == 0` and `!(x == 0) || 1 / x == 0`, where
    // when `x == 0` the left side of `||` is false so the division IS evaluated!) MUST fail.
    for (label, src, ob_suffix) in [
        (
            "unguarded_requires_div",
            "module m;\nfn f(x: u8) -> u8 requires 1u8 / x == 0u8 { return x; }\n",
            "requires:0:safety",
        ),
        (
            "requires_overflow",
            "module m;\nfn f(x: u8) -> u8 requires x + 1u8 > x { return x; }\n",
            "requires:0:safety",
        ),
        (
            "eq_zero_implies_evaluates_div_when_zero",
            "module m;\nfn f(x: u8) -> u8 requires x == 0u8 ==> 1u8 / x == 0u8 { return x; }\n",
            "requires:0:safety",
        ),
        (
            "not_eq_zero_or_evaluates_div_when_zero",
            "module m;\nfn f(x: u8) -> u8 requires !(x == 0u8) || 1u8 / x == 0u8 { return x; }\n",
            "requires:0:safety",
        ),
        (
            "eq_zero_and_evaluates_div_when_zero",
            "module m;\nfn f(x: u8) -> u8 requires x == 0u8 && 1u8 / x == 0u8 { return x; }\n",
            "requires:0:safety",
        ),
        (
            "unguarded_ensures_div",
            "module m;\nfn f(x: u8) -> u8 ensures 1u8 / result == 0u8 { return x; }\n",
            "ensures:0:safety",
        ),
        (
            "ensures_eq_zero_implies_evaluates_div_when_zero",
            "module m;\nfn f(x: u8) -> u8 ensures result == 0u8 ==> 1u8 / result == 0u8 { return x; }\n",
            "ensures:0:safety",
        ),
    ] {
        let snap = source(src);
        let (id, report) = verify_built_in(&snap, "m", "f");
        let ev = obligation(&report, &format!("{id}:{ob_suffix}"));
        assert_eq!(ev.kind, ObligationKind::PredicateSafety, "{label}");
        assert_eq!(ev.status, Status::Disproved, "{label}: {ev:?}");
    }
}

#[test]
fn vacuous_preconditions_disprove_precondition_sat_and_flag_dependents() {
    let cases = [
        (
            "requires_false",
            "module m;\nfn f(x: u16) -> u16\n    requires false\n    ensures result == x\n{\n    return 1u16 / 0u16;\n}\n",
        ),
        (
            "contradictory_range",
            "module m;\nfn f(sample: u16) -> u16\n    requires sample < 10u16 && sample > 20u16\n    ensures result == 0u16\n{\n    return sample;\n}\n",
        ),
        (
            "disjoint_refinement_and_requires",
            "module m;\ntype Small = u8 where 0 <= value <= 10;\nfn f(x: Small) -> u8\n    requires x > 10u8\n    ensures result == 0u8\n{\n    return x;\n}\n",
        ),
        (
            "contradictory_pair_of_requires",
            "module m;\nfn f(x: u8) -> u8\n    requires x == 10u8\n    requires x == 11u8\n    ensures result == 0u8\n{\n    return x;\n}\n",
        ),
        (
            "two_var_contradiction",
            "module m;\nfn f(x: u8, y: u8) -> u8\n    requires x == y\n    requires x < 5u8\n    requires y > 10u8\n    ensures result == 0u8\n{\n    return x;\n}\n",
        ),
    ];

    for (label, src) in cases {
        let snap = source(src);
        let (id, report) = verify_built_in(&snap, "m", "f");
        let pre = obligation(&report, &format!("{id}:precondition_sat"));
        assert_eq!(pre.kind, ObligationKind::PreconditionSat, "{label}");
        assert_eq!(pre.status, Status::Disproved, "{label}: {pre:?}");

        let safety = obligation(&report, &format!("{id}:safety"));
        assert!(
            safety.vacuous,
            "{label}: safety must be vacuous: {safety:?}"
        );

        let ens_safety = obligation(&report, &format!("{id}:ensures:0:safety"));
        assert!(
            ens_safety.vacuous,
            "{label}: ensures:0:safety must be vacuous: {ens_safety:?}"
        );

        let post = obligation(&report, &format!("{id}:ensures:0"));
        assert!(
            post.vacuous,
            "{label}: postcondition must be vacuous: {post:?}"
        );
    }
}

#[test]
fn check_evidence_detects_fresh_statuses_and_every_staleness_condition() {
    let base_snap = source(ADC_VERIFIED_INLINE);
    let (base_id, base_report) = verify_built_in(&base_snap, "metrology", "adc_to_mv");
    let fresh_ev = obligation(&base_report, &format!("{base_id}:ensures:2")).clone();
    assert_eq!(check_evidence(&base_snap, &fresh_ev), Status::Verified);

    // Fresh DISPROVED stays DISPROVED.
    let zero_snap = source(ADC_CONST_ZERO_INLINE);
    let (zero_id, zero_report) = verify_built_in(&zero_snap, "metrology", "adc_to_mv");
    let disproved_ev = obligation(&zero_report, &format!("{zero_id}:ensures:2")).clone();
    assert_eq!(check_evidence(&zero_snap, &disproved_ev), Status::Disproved);

    // Fresh UNKNOWN stays UNKNOWN.
    let unknown_opts = built_in_options(10);
    let unknown_report =
        verify_function(&base_snap, &base_id, &unknown_opts).expect("verify capped");
    let unknown_ev = obligation(&unknown_report, &format!("{base_id}:ensures:2")).clone();
    if unknown_ev.status == Status::Unknown {
        assert_eq!(check_evidence(&base_snap, &unknown_ev), Status::Unknown);
    }

    // Body edit -> STALE.
    assert_eq!(check_evidence(&zero_snap, &fresh_ev), Status::Stale);

    // Contract edit -> STALE.
    let contract_edit = source(&ADC_VERIFIED_INLINE.replace("3300u32", "3301u32"));
    assert_eq!(check_evidence(&contract_edit, &fresh_ev), Status::Stale);

    // Referenced refined-type bound edit (function record unchanged!) -> STALE.
    let bound_edit =
        source(&ADC_VERIFIED_INLINE.replace("0 <= value <= 4095", "0 <= value <= 4094"));
    assert_eq!(
        bound_edit.revision(&base_id),
        base_snap.revision(&base_id),
        "function local revision should remain unchanged on bound edit"
    );
    assert_eq!(check_evidence(&bound_edit, &fresh_ev), Status::Stale);

    // Callee edit (caller record unchanged!) -> STALE.
    let callee_base = source(
        "module m;\nfn callee(x: u8) -> u8 { return x; }\nfn caller(x: u8) -> u8 ensures result == x { return callee(x); }\n",
    );
    let (caller_id, caller_report) = verify_built_in(&callee_base, "m", "caller");
    let caller_ev = obligation(&caller_report, &format!("{caller_id}:ensures:0")).clone();
    assert_eq!(check_evidence(&callee_base, &caller_ev), Status::Verified);
    let callee_edited = source(
        "module m;\nfn callee(x: u8) -> u8 { return 0u8; }\nfn caller(x: u8) -> u8 ensures result == x { return callee(x); }\n",
    );
    assert_eq!(
        callee_edited.revision(&caller_id),
        callee_base.revision(&caller_id)
    );
    assert_eq!(check_evidence(&callee_edited, &caller_ev), Status::Stale);

    // Unrelated edit (changes snapshot_hash) -> STALE.
    let unrelated = source(&format!(
        "{ADC_VERIFIED_INLINE}\nfn extra() -> u8 {{ return 1u8; }}\n"
    ));
    assert_eq!(check_evidence(&unrelated, &fresh_ev), Status::Stale);

    // Direct field tampering: snapshot_hash, entity_revision, formula_hash, id, function.
    let mut bad_snap_hash = fresh_ev.clone();
    bad_snap_hash.snapshot_hash = "0".repeat(64);
    assert_eq!(check_evidence(&base_snap, &bad_snap_hash), Status::Stale);

    let mut bad_rev = fresh_ev.clone();
    bad_rev.entity_revision = "0".repeat(64);
    assert_eq!(check_evidence(&base_snap, &bad_rev), Status::Stale);

    let mut bad_formula = fresh_ev.clone();
    bad_formula.formula_hash = "0".repeat(64);
    assert_eq!(check_evidence(&base_snap, &bad_formula), Status::Stale);

    let mut bad_id = fresh_ev.clone();
    bad_id.id = format!("{base_id}:ensures:99");
    assert_eq!(check_evidence(&base_snap, &bad_id), Status::Stale);

    let mut bad_fn = fresh_ev.clone();
    bad_fn.function = "nonexistent_fn".into();
    assert_eq!(check_evidence(&base_snap, &bad_fn), Status::Stale);

    // Reverting restores identical hash/revision/formula_hash so original evidence is valid again.
    let reverted = source(ADC_VERIFIED_INLINE);
    assert_eq!(check_evidence(&reverted, &fresh_ev), Status::Verified);
}

#[test]
fn large_domains_and_max_exact_domain_yield_unknown_never_false_verified() {
    // True relational property on domain >> 65_536 where non-relational interval propagation loses
    // correlation. Must yield UNKNOWN (never VERIFIED, never DISPROVED).
    let large_u32 = source(
        r#"
module m;
fn sub_add(a: u32, b: u32) -> bool
    requires a >= b && a <= 1000000u32
    ensures result == true
{
    return (a - b) + b == a;
}
"#,
    );
    let (id_u32, rep_u32) = verify_built_in(&large_u32, "m", "sub_add");
    let post_u32 = obligation(&rep_u32, &format!("{id_u32}:ensures:0"));
    assert_eq!(post_u32.status, Status::Unknown, "{post_u32:?}");

    let large_u64 = source(
        r#"
module m;
fn roundtrip(x: u64) -> u64
    requires x <= 100000u64
    ensures result == x
{
    return (x + 1u64) - 1u64;
}
"#,
    );
    let (id_u64, rep_u64) = verify_built_in(&large_u64, "m", "roundtrip");
    let post_u64 = obligation(&rep_u64, &format!("{id_u64}:ensures:0"));
    assert_eq!(post_u64.status, Status::Unknown, "{post_u64:?}");

    // `max_exact_domain` cap on Adc12 (domain size 4096):
    // 1) Relational `(sample / 2) * 2 <= sample` passes with default 65_536, UNKNOWN at 10.
    let adc_rel = source(
        r#"
module m;
type Adc12 = u16 where 0 <= value <= 4095;
fn even_floor(sample: Adc12) -> u16
    ensures result <= sample
{
    return (sample / 2u16) * 2u16;
}
"#,
    );
    let (rel_id, rel_full) = verify_built_in(&adc_rel, "m", "even_floor");
    assert_eq!(
        obligation(&rel_full, &format!("{rel_id}:ensures:0")).status,
        Status::Verified
    );
    let rel_capped = verify_function(&adc_rel, &rel_id, &built_in_options(10)).expect("capped");
    assert_eq!(
        obligation(&rel_capped, &format!("{rel_id}:ensures:0")).status,
        Status::Unknown
    );

    // 2) `adc_to_mv` with max_exact_domain = 10: `safety` and `result <= 3300` remain proved by
    // interval propagation; endpoint implications may be soundly proved via antecedent-narrowed
    // interval propagation or return `UNKNOWN`, and MUST never be `DISPROVED`.
    let adc = source(ADC_VERIFIED_INLINE);
    let adc_id = fn_id(&adc, "metrology", "adc_to_mv");
    let capped = verify_function(&adc, &adc_id, &built_in_options(10)).expect("adc capped");
    assert_eq!(
        obligation(&capped, &format!("{adc_id}:safety")).status,
        Status::Verified
    );
    assert_eq!(
        obligation(&capped, &format!("{adc_id}:ensures:0")).status,
        Status::Verified
    );
    assert!(matches!(
        obligation(&capped, &format!("{adc_id}:ensures:1")).status,
        Status::Verified | Status::Unknown
    ));
    assert!(matches!(
        obligation(&capped, &format!("{adc_id}:ensures:2")).status,
        Status::Verified | Status::Unknown
    ));

    // Narrow extreme u64/i64 domains remain exact (no i128 overflow bugs in verifier).
    let u64_edge = source(
        r#"
module m;
type Top = u64 where 18446744073709551613 <= value <= 18446744073709551615;
fn bad_inc(x: Top) -> u64 { return x + 1u64; }
fn ok_id(x: Top) -> u64 ensures result == x { return x + 0u64; }
"#,
    );
    let (bad_id, bad_rep) = verify_built_in(&u64_edge, "m", "bad_inc");
    let bad_safety = obligation(&bad_rep, &format!("{bad_id}:safety"));
    assert_eq!(bad_safety.status, Status::Disproved);
    assert_eq!(
        bad_safety
            .counterexample
            .as_ref()
            .unwrap()
            .fault
            .as_ref()
            .unwrap()
            .code,
        "overflow"
    );
    let (_, ok_rep) = verify_built_in(&u64_edge, "m", "ok_id");
    for ev in &ok_rep.obligations {
        assert_eq!(ev.status, Status::Verified, "{ev:?}");
    }

    let i64_edge = source(
        r#"
module m;
type Bot = i64 where -9223372036854775808 <= value <= -9223372036854775807;
fn bad_div(x: Bot) -> i64 { return x / -1i64; }
"#,
    );
    let (i64_id, i64_rep) = verify_built_in(&i64_edge, "m", "bad_div");
    let i64_safety = obligation(&i64_rep, &format!("{i64_id}:safety"));
    assert_eq!(i64_safety.status, Status::Disproved);
    assert_eq!(
        i64_safety
            .counterexample
            .as_ref()
            .unwrap()
            .fault
            .as_ref()
            .unwrap()
            .code,
        "overflow"
    );

    // Unknown function ID returns Diagnostic error.
    let err = verify_function(&adc, "no_such_fn", &built_in_options(65_536))
        .expect_err("unknown function must error");
    assert!(!err.code.is_empty());
}

#[test]
fn replay_counterexample_rejects_fault_outside_precondition_and_mismatched_function() {
    let guarded =
        source("module m;\nfn safe_div(x: u8) -> u8 requires x != 0u8 { return 10u8 / x; }\n");
    let (div_id, div_report) = verify_built_in(&guarded, "m", "safe_div");
    assert_eq!(
        obligation(&div_report, &format!("{div_id}:safety")).status,
        Status::Verified
    );
    let violates_requires = Counterexample {
        function: div_id.clone(),
        args: vec![Value::Int {
            ty: Primitive::U8,
            value: 0,
        }],
        observed: None,
        fault: Some(verent::Fault {
            code: "division_by_zero".into(),
            function: "wrong_fn".into(),
            steps: 0,
            message: "forged".into(),
        }),
        expected: "safe execution".into(),
        replayed: false,
    };
    assert!(
        !replay_counterexample(&guarded, &violates_requires).expect("replay outside requires"),
        "fault on input violating `requires` or wrong fault.function must not replay as confirmed"
    );

    let adc = source(ADC_VERIFIED_INLINE);
    let adc_id = fn_id(&adc, "metrology", "adc_to_mv");
    let violates_refinement = Counterexample {
        function: adc_id,
        args: vec![Value::Int {
            ty: Primitive::U16,
            value: 4096,
        }],
        observed: None,
        fault: Some(verent::Fault {
            code: "refinement".into(),
            function: "wrong_fn".into(),
            steps: 0,
            message: "forged".into(),
        }),
        expected: "safe execution".into(),
        replayed: false,
    };
    assert!(
        !replay_counterexample(&adc, &violates_refinement).expect("replay outside refinement"),
        "fault on input violating parameter refinement must not replay as confirmed"
    );
}

#[test]
fn emit_smt2_produces_balanced_qfbv_and_rejects_unknown_targets() {
    let adc = source(ADC_VERIFIED_INLINE);
    let adc_id = fn_id(&adc, "metrology", "adc_to_mv");
    for ob_suffix in [
        "precondition_sat",
        "safety",
        "ensures:0",
        "ensures:1",
        "ensures:2",
        "ensures:0:safety",
    ] {
        let ob_id = format!("{adc_id}:{ob_suffix}");
        let smt_a = emit_smt2(&adc, &adc_id, &ob_id).expect("emit_smt2 A");
        let smt_b = emit_smt2(&adc, &adc_id, &ob_id).expect("emit_smt2 B");
        assert_eq!(smt_a, smt_b, "emit_smt2 must be deterministic for {ob_id}");
        assert!(
            smt_a.contains("QF_BV"),
            "missing QF_BV in {ob_id}:\n{smt_a}"
        );
        assert!(
            smt_a.contains("BitVec"),
            "missing BitVec declarations in {ob_id}:\n{smt_a}"
        );
        assert!(
            smt_a.contains("(check-sat)"),
            "missing (check-sat) in {ob_id}:\n{smt_a}"
        );
        assert!(
            smt_parens_balanced(&smt_a),
            "unbalanced parens in {ob_id}:\n{smt_a}"
        );
    }

    // Exercise signed/unsigned ops, if, let, call, widen, convert, not, implies.
    let rich = source(
        r#"
module m;
fn helper(a: i16) -> i16 {
    return a - 1i16;
}
fn f(x: i8, y: u16) -> i16
    requires !(x == 0i8) ==> y < 100u16
    ensures result == widen<i16>(x) - 1i16
{
    let w: i16 = if x < 0i8 { widen<i16>(x) } else { convert<i16>(y) };
    return helper(w) / 2i16;
}
"#,
    );
    let rich_id = fn_id(&rich, "m", "f");
    let rich_safety = emit_smt2(&rich, &rich_id, &format!("{rich_id}:safety")).expect("rich smt2");
    assert!(rich_safety.contains("QF_BV"));
    assert!(rich_safety.contains("BitVec"));
    assert!(rich_safety.contains("(check-sat)"));
    assert!(smt_parens_balanced(&rich_safety));

    assert!(emit_smt2(&adc, "missing_fn", "missing_ob").is_err());
    assert!(emit_smt2(&adc, &adc_id, &format!("{adc_id}:missing")).is_err());
}

#[cfg(unix)]
struct Scratch(PathBuf);

#[cfg(unix)]
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m4-verifier-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create scratch dir: {e}"),
            }
        }
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, body).expect("write mock solver");
        let mut perms = fs::metadata(&path).expect("stat script").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod +x script");
        path
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

#[cfg(unix)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn smt_options(solver: PathBuf, timeout_ms: u64) -> VerifyOptions {
    VerifyOptions {
        solver: SolverOption::SmtLib(solver),
        max_exact_domain: 0,
        timeout_ms,
    }
}

#[cfg(unix)]
#[test]
fn smtlib_adapter_handles_unsat_sat_replay_unreplayable_unknown_timeout_and_missing() {
    let scratch = Scratch::new();
    let snap = source(
        r#"
module m;
fn check_val(x: u32) -> u32
    requires x <= 100000u32
    ensures result == x
{
    return if x == 90000u32 { 0u32 } else { x };
}
"#,
    );
    let id = fn_id(&snap, "m", "check_val");
    let pre_id = format!("{id}:precondition_sat");
    let post_id = format!("{id}:ensures:0");
    let pre_smt = emit_smt2(&snap, &id, &pre_id).expect("pre_smt");
    let pre_prefix = pre_smt.split("(check-sat)").next().unwrap().to_string();
    let pre_file = scratch.path("pre_prefix.smt2");
    fs::write(&pre_file, pre_prefix).expect("write pre prefix");

    // Helper script template: reads from file arg or stdin, returns `sat` for precondition_sat.
    let pre_file_str = pre_file.display();

    // 1. `unsat` -> VERIFIED
    let unsat_script = scratch.write_script(
        "mock_unsat.sh",
        &format!(
            r#"#!/bin/sh
if [ -n "$1" ]; then
    input=$(cat "$1")
else
    input=$(cat)
fi
pre=$(cat '{pre_file_str}')
case "$input" in
    "$pre"*) echo "sat" ;;
    *) echo "unsat" ;;
esac
"#
        ),
    );
    let unsat_rep =
        verify_function(&snap, &id, &smt_options(unsat_script, 5_000)).expect("smt unsat report");
    let unsat_post = obligation(&unsat_rep, &post_id);
    assert_eq!(unsat_post.status, Status::Verified, "{unsat_post:?}");
    assert!(!unsat_post.verifier.is_empty());
    assert_ne!(unsat_post.verifier, "verent-exact:1");

    // 2. `sat` with valid failing model (x = 90000 -> observed 0 != 90000) -> DISPROVED, replayed.
    let sat_fail_script = scratch.write_script(
        "mock_sat_fail.sh",
        r#"#!/bin/sh
if [ -n "$1" ]; then
    input=$(cat "$1")
else
    input=$(cat)
fi
echo "sat"
var=$(printf '%s\n' "$input" | sed -n 's/.*(declare-const \([^ ]*\) (_ BitVec 32)).*/\1/p; s/.*(declare-fun \([^ ]*\) () (_ BitVec 32)).*/\1/p' | head -n 1)
case "$input" in
    *"get-model"*)
        printf '(\n  (define-fun %s () (_ BitVec 32) (_ bv90000 32))\n)\n' "$var"
        ;;
    *"get-value"*)
        printf '((%s (_ bv90000 32)))\n' "$var"
        ;;
esac
"#,
    );
    let sat_fail_rep = verify_function(&snap, &id, &smt_options(sat_fail_script, 5_000))
        .expect("smt sat fail report");
    let sat_fail_post = obligation(&sat_fail_rep, &post_id);
    assert_eq!(sat_fail_post.status, Status::Disproved, "{sat_fail_post:?}");
    let ce = sat_fail_post
        .counterexample
        .as_ref()
        .expect("replayed counterexample");
    assert!(ce.replayed);
    assert_eq!(
        ce.args,
        vec![Value::Int {
            ty: Primitive::U32,
            value: 90_000,
        }]
    );
    assert_eq!(
        ce.observed,
        Some(Value::Int {
            ty: Primitive::U32,
            value: 0,
        })
    );

    // 3. `sat` with non-failing / unreplayable model (x = 42 -> observed 42 == 42) -> UNKNOWN.
    let sat_bad_script = scratch.write_script(
        "mock_sat_bad.sh",
        r#"#!/bin/sh
if [ -n "$1" ]; then
    input=$(cat "$1")
else
    input=$(cat)
fi
echo "sat"
var=$(printf '%s\n' "$input" | sed -n 's/.*(declare-const \([^ ]*\) (_ BitVec 32)).*/\1/p; s/.*(declare-fun \([^ ]*\) () (_ BitVec 32)).*/\1/p' | head -n 1)
case "$input" in
    *"get-model"*)
        printf '(\n  (define-fun %s () (_ BitVec 32) (_ bv42 32))\n)\n' "$var"
        ;;
    *"get-value"*)
        printf '((%s (_ bv42 32)))\n' "$var"
        ;;
esac
"#,
    );
    let sat_bad_rep = verify_function(&snap, &id, &smt_options(sat_bad_script, 5_000))
        .expect("smt sat bad report");
    let sat_bad_post = obligation(&sat_bad_rep, &post_id);
    assert_eq!(sat_bad_post.status, Status::Unknown, "{sat_bad_post:?}");

    // 4. `unknown` -> UNKNOWN.
    let unknown_script = scratch.write_script("mock_unknown.sh", "#!/bin/sh\necho unknown\n");
    let unknown_rep = verify_function(&snap, &id, &smt_options(unknown_script, 5_000))
        .expect("smt unknown report");
    assert_eq!(obligation(&unknown_rep, &post_id).status, Status::Unknown);

    // 5. Timeout (`sleep 2` past `timeout_ms: 100`) -> UNKNOWN quickly.
    let sleep_script = scratch.write_script("mock_sleep.sh", "#!/bin/sh\nsleep 2\necho unsat\n");
    let start = Instant::now();
    let timeout_rep =
        verify_function(&snap, &id, &smt_options(sleep_script, 100)).expect("smt timeout report");
    let elapsed = start.elapsed();
    assert_eq!(obligation(&timeout_rep, &post_id).status, Status::Unknown);
    assert!(
        elapsed.as_millis() < 1_800,
        "timeout should abort solver well before sleep completes, took {elapsed:?}"
    );

    // 6. Missing binary path -> UNKNOWN.
    let missing = scratch.path("does_not_exist_solver_binary");
    let missing_rep = verify_function(&snap, &id, &smt_options(missing, 5_000))
        .expect("smt missing binary report");
    assert_eq!(obligation(&missing_rep, &post_id).status, Status::Unknown);
}
