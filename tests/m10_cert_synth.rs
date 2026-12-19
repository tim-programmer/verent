//! Independent M10 proof certificate emission/verification, synthesis candidate
//! ranking, and CLI tests. Derived strictly from `docs/SPECIFICATION.md` §18.3–§18.5
//! and `docs/DECISIONS.md` D035.

use serde::Serialize;
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::{
    apply_edits, emit_certificates, import_source, rank_candidates, verify_certificate,
    verify_certificate_with_options, CandidateSpec, CertKind, EditOp, ObligationKind, Primitive,
    ProofCertificate, Snapshot, SolverOption, Status, Value, VerifyOptions,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-m10-cs-{}-{}",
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

fn rev_of(snap: &Snapshot, id: &str) -> String {
    snap.revision(id)
        .unwrap_or_else(|| panic!("missing revision for {id}"))
        .to_string()
}

fn flip_hex(digest: &str) -> String {
    let mut chars: Vec<char> = digest.chars().collect();
    let last = chars.last_mut().expect("non-empty digest");
    *last = if *last == '0' { '1' } else { '0' };
    chars.into_iter().collect()
}

fn builtin_opts() -> VerifyOptions {
    VerifyOptions {
        solver: SolverOption::BuiltInOnly,
        ..VerifyOptions::default()
    }
}

#[test]
fn certificates_for_adc_are_deterministic_valid_and_detect_tamper_or_staleness() {
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let fn_id = id_of(&adc, "metrology", "adc_to_mv");
    let opts = builtin_opts();

    let certs_a = emit_certificates(&adc, &fn_id, &opts).expect("emit certs A");
    let certs_b = emit_certificates(&adc, &fn_id, &opts).expect("emit certs B");
    assert!(!certs_a.is_empty());
    assert_eq!(certs_a, certs_b, "certificates must be deterministic");

    let mut saw_exhaustive = false;
    for cert in &certs_a {
        assert_eq!(cert.schema, 1);
        assert_eq!(cert.snapshot_hash, adc.hash());
        assert_eq!(cert.function_id, fn_id);
        assert_eq!(cert.status, Status::Verified);
        assert!(!cert.certificate_id.is_empty());
        assert!(!cert.witness_digest.is_empty());
        assert!(!cert.verifier.is_empty());
        match &cert.kind {
            CertKind::ExhaustiveFiniteDomain {
                domain_size,
                checked_inputs,
            } => {
                assert!(*domain_size > 0);
                assert_eq!(checked_inputs, domain_size);
                saw_exhaustive = true;
            }
            CertKind::IntervalSoundness => {}
            CertKind::Unverified { reason } => {
                panic!("verified ADC obligation unexpectedly unverified: {reason}")
            }
        }
        let check = verify_certificate(&adc, cert).expect("verify fresh cert");
        assert!(check.valid, "expected VALID, got {check:?}");
        assert_eq!(check.status, "VALID");
    }
    assert!(
        saw_exhaustive,
        "expected at least one ExhaustiveFiniteDomain certificate for ADC: {certs_a:?}"
    );

    // Tampered certificate_id -> TAMPERED.
    let mut bad_id = certs_a[0].clone();
    bad_id.certificate_id = flip_hex(&bad_id.certificate_id);
    let r_id = verify_certificate(&adc, &bad_id).expect("verify tampered id");
    assert!(!r_id.valid);
    assert_eq!(r_id.status, "TAMPERED");

    // Tampered witness_digest -> TAMPERED.
    let mut bad_wit = certs_a[0].clone();
    bad_wit.witness_digest = flip_hex(&bad_wit.witness_digest);
    let r_wit = verify_certificate(&adc, &bad_wit).expect("verify tampered witness");
    assert!(!r_wit.valid);
    assert_eq!(r_wit.status, "TAMPERED");

    // Mutated snapshot body -> STALE.
    let mutated = apply_edits(
        &adc,
        &[EditOp::ReplaceBodyVrn {
            entity: fn_id.clone(),
            expected_entity_revision: rev_of(&adc, &fn_id),
            body_vrn: "let scaled: u32 = widen<u32>(sample) * 3300u32; return scaled / 4095u32;"
                .into(),
        }],
    )
    .expect("mutated body snapshot");
    let r_stale = verify_certificate(&mutated, &certs_a[0]).expect("verify stale cert");
    assert!(!r_stale.valid);
    assert_eq!(r_stale.status, "STALE");
}

#[test]
fn certificates_never_forge_l1_unknown_obligations() {
    let w4 = load_example("w4_window.vrn", "w4_window.manifest.json");
    let sum_id = id_of(&w4, "window", "window_sum");
    let certs = emit_certificates(&w4, &sum_id, &builtin_opts()).expect("emit certs for L1");
    assert!(!certs.is_empty());
    for cert in &certs {
        assert_eq!(cert.schema, 1);
        assert_ne!(
            cert.status,
            Status::Verified,
            "L1 UNKNOWN obligation must never be marked VERIFIED: {cert:?}"
        );
        assert!(
            matches!(cert.kind, CertKind::Unverified { .. }),
            "L1 UNKNOWN obligation must use CertKind::Unverified: {cert:?}"
        );
        let check = verify_certificate(&w4, cert).expect("verify L1 cert");
        assert!(!check.valid);
        assert_eq!(check.status, "UNVERIFIED");
    }
}

#[test]
fn rank_candidates_prefers_verified_faster_optimization_and_rejects_bad_candidates() {
    let base = load_src(
        r#"
module opt;

type Small = u8 where 0 <= value <= 31;

fn double_val(x: Small) -> u16
    ensures result == widen<u16>(x) * 2u16
{
    let a: u16 = widen<u16>(x);
    let b: u16 = a + 0u16;
    let c: u16 = b * 1u16;
    return c + a;
}
"#,
    );
    let fn_id = id_of(&base, "opt", "double_val");
    let rev = rev_of(&base, &fn_id);
    let inputs: Vec<Vec<Value>> = [0i128, 1, 7, 15, 31]
        .into_iter()
        .map(|v| {
            vec![Value::Int {
                ty: Primitive::U8,
                value: v,
            }]
        })
        .collect();

    let candidates = vec![
        CandidateSpec {
            id: "baseline".into(),
            label: "Unoptimized baseline".into(),
            ops: vec![],
        },
        CandidateSpec {
            id: "opt_tie_b".into(),
            label: "Direct multiply (tie B)".into(),
            ops: vec![EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev.clone(),
                body_vrn: "return widen<u16>(x) * 2u16;".into(),
            }],
        },
        CandidateSpec {
            id: "opt_tie_a".into(),
            label: "Direct multiply (tie A)".into(),
            ops: vec![EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev.clone(),
                body_vrn: "return widen<u16>(x) * 2u16;".into(),
            }],
        },
        CandidateSpec {
            id: "faulty_zero".into(),
            label: "Faulty constant zero".into(),
            ops: vec![EditOp::ReplaceBodyVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev.clone(),
                body_vrn: "return 0u16;".into(),
            }],
        },
        CandidateSpec {
            id: "contract_break".into(),
            label: "Drops ensures contract".into(),
            ops: vec![EditOp::ReplaceContractsVrn {
                entity: fn_id.clone(),
                expected_entity_revision: rev,
                requires_vrn: vec![],
                ensures_vrn: vec![],
            }],
        },
    ];

    let report = rank_candidates(&base, &fn_id, &candidates, &inputs, &builtin_opts(), true)
        .expect("rank candidates");
    assert_eq!(report.base_hash, base.hash());
    assert_eq!(report.target_function, fn_id);
    assert!(report.baseline_total_steps > 0);
    assert_eq!(report.ranked.len(), 5);
    assert_eq!(
        report.winner_id.as_deref(),
        Some("opt_tie_a"),
        "expected deterministic tie-break winner opt_tie_a: {report:?}"
    );

    // Accepted candidates come before rejected candidates.
    assert_eq!(report.ranked[0].id, "opt_tie_a");
    assert_eq!(report.ranked[1].id, "opt_tie_b");
    assert_eq!(report.ranked[2].id, "baseline");

    let win = &report.ranked[0];
    assert!(win.accepted);
    assert!(win.metrics.all_verified);
    assert!(win.metrics.non_vacuous);
    assert!(win.metrics.compatible);
    assert_eq!(win.metrics.c11_differential_ok, Some(true));
    assert_eq!(
        win.metrics.certified_obligations,
        win.metrics.total_obligations
    );
    assert!(win.metrics.total_steps < report.baseline_total_steps);
    assert!(win.metrics.step_delta < 0);
    assert!(win.metrics.step_reduction_pct > 0.0);
    assert!(!win.certificates.is_empty());

    let base_cand = &report.ranked[2];
    assert!(base_cand.accepted);
    assert_eq!(base_cand.metrics.step_delta, 0);
    assert_eq!(base_cand.metrics.total_steps, report.baseline_total_steps);

    // Rejected candidates stay after accepted ones with explicit reasons.
    for bad_id in ["faulty_zero", "contract_break"] {
        let bad = report.ranked.iter().find(|r| r.id == bad_id).unwrap();
        assert!(!bad.accepted, "{bad_id} must be rejected");
        assert!(bad.rejection_reason.is_some());
    }
    let pos_fault = report
        .ranked
        .iter()
        .position(|r| r.id == "faulty_zero")
        .unwrap();
    let pos_break = report
        .ranked
        .iter()
        .position(|r| r.id == "contract_break")
        .unwrap();
    assert!(pos_fault >= 3 && pos_break >= 3);

    // check_c11 == false leaves c11_differential_ok as None.
    let no_c11 = rank_candidates(
        &base,
        &fn_id,
        &candidates[..1],
        &inputs,
        &builtin_opts(),
        false,
    )
    .expect("rank without C11");
    assert_eq!(no_c11.ranked[0].metrics.c11_differential_ok, None);
}

#[test]
fn cli_certify_verify_cert_and_demo_m10_pilot() {
    let scratch = Scratch::new();
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let snap_path = scratch.path("adc.json");
    fs::write(&snap_path, adc.canonical_json()).unwrap();

    // 1. `verent certify SNAPSHOT.json MODULE.FUNCTION`
    let cert_out = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "certify",
            snap_path.to_str().unwrap(),
            "metrology.adc_to_mv",
        ])
        .output()
        .expect("run verent certify");
    assert_eq!(
        cert_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&cert_out.stderr)
    );
    assert!(cert_out.stderr.is_empty());
    let certs: Vec<ProofCertificate> =
        serde_json::from_slice(&cert_out.stdout).expect("parse ProofCertificate array");
    assert!(!certs.is_empty());

    // 2. `verent verify-cert` VALID (exit 0).
    let valid_cert_p = scratch.path("valid_cert.json");
    fs::write(&valid_cert_p, serde_json::to_vec(&certs[0]).unwrap()).unwrap();
    let ok = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "verify-cert",
            snap_path.to_str().unwrap(),
            valid_cert_p.to_str().unwrap(),
        ])
        .output()
        .expect("run verify-cert (valid)");
    assert_eq!(
        ok.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let ok_json: Json = serde_json::from_slice(&ok.stdout).expect("verify-cert JSON");
    assert_eq!(ok_json["valid"], true);
    assert_eq!(ok_json["status"], "VALID");

    // 3. `verent verify-cert` TAMPERED (nonzero exit).
    let mut tampered = certs[0].clone();
    tampered.certificate_id = flip_hex(&tampered.certificate_id);
    let tampered_p = scratch.path("tampered_cert.json");
    fs::write(&tampered_p, serde_json::to_vec(&tampered).unwrap()).unwrap();
    let bad = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "verify-cert",
            snap_path.to_str().unwrap(),
            tampered_p.to_str().unwrap(),
        ])
        .output()
        .expect("run verify-cert (tampered)");
    assert_ne!(bad.status.code(), Some(0));
    let bad_json: Json = serde_json::from_slice(&bad.stdout).expect("tampered verify-cert JSON");
    assert_eq!(bad_json["valid"], false);
    assert_eq!(bad_json["status"], "TAMPERED");

    // 4. `verent verify-cert` STALE (nonzero exit).
    let fn_id = id_of(&adc, "metrology", "adc_to_mv");
    let mutated = apply_edits(
        &adc,
        &[EditOp::ReplaceBodyVrn {
            entity: fn_id.clone(),
            expected_entity_revision: rev_of(&adc, &fn_id),
            body_vrn: "let scaled: u32 = widen<u32>(sample) * 3300u32; return scaled / 4095u32;"
                .into(),
        }],
    )
    .unwrap();
    let mut_p = scratch.path("adc_mut.json");
    fs::write(&mut_p, mutated.canonical_json()).unwrap();
    let stale = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "verify-cert",
            mut_p.to_str().unwrap(),
            valid_cert_p.to_str().unwrap(),
        ])
        .output()
        .expect("run verify-cert (stale)");
    assert_ne!(stale.status.code(), Some(0));
    let stale_json: Json = serde_json::from_slice(&stale.stdout).expect("stale verify-cert JSON");
    assert_eq!(stale_json["valid"], false);
    assert_eq!(stale_json["status"], "STALE");

    // 5. `verent verify-cert` UNVERIFIED on L1 (nonzero exit).
    let w4 = load_example("w4_window.vrn", "w4_window.manifest.json");
    let w4_p = scratch.path("w4.json");
    fs::write(&w4_p, w4.canonical_json()).unwrap();
    let w4_cert_out = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(["certify", w4_p.to_str().unwrap(), "window.window_sum"])
        .output()
        .expect("run certify on L1");
    assert_eq!(w4_cert_out.status.code(), Some(0));
    let w4_certs: Vec<ProofCertificate> = serde_json::from_slice(&w4_cert_out.stdout).unwrap();
    let w4_cert_p = scratch.path("w4_cert.json");
    fs::write(&w4_cert_p, serde_json::to_vec(&w4_certs[0]).unwrap()).unwrap();
    let unv = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args([
            "verify-cert",
            w4_p.to_str().unwrap(),
            w4_cert_p.to_str().unwrap(),
        ])
        .output()
        .expect("run verify-cert (unverified)");
    assert_ne!(unv.status.code(), Some(0));
    let unv_json: Json = serde_json::from_slice(&unv.stdout).expect("unverified verify-cert JSON");
    assert_eq!(unv_json["valid"], false);
    assert_eq!(unv_json["status"], "UNVERIFIED");

    // 6. `verent demo m10-pilot` exits 0 deterministically showing governed change + verified optimization.
    let demo_a = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(["demo", "m10-pilot"])
        .output()
        .expect("run demo m10-pilot A");
    let demo_b = Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(["demo", "m10-pilot"])
        .output()
        .expect("run demo m10-pilot B");
    assert_eq!(
        demo_a.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&demo_a.stderr)
    );
    assert!(demo_a.stderr.is_empty());
    assert_eq!(
        demo_a.stdout, demo_b.stdout,
        "demo m10-pilot must be deterministic"
    );
    let text = String::from_utf8(demo_a.stdout).expect("UTF-8 demo output");
    let lower = text.to_ascii_lowercase();
    assert!(
        lower.contains("req") || lower.contains("requirement"),
        "missing requirement change in demo output:\n{text}"
    );
    assert!(
        lower.contains("step") && (lower.contains("reduc") || lower.contains('%')),
        "missing measured step reduction in demo output:\n{text}"
    );
}

fn sha256_domain(domain: &[u8], payload: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(payload).expect("serialize certificate payload");
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn rehash_cert(cert: &mut ProofCertificate) {
    #[derive(Serialize)]
    struct WitnessPayload<'a> {
        schema: u32,
        snapshot_hash: &'a str,
        function_id: &'a str,
        entity_revision: &'a str,
        obligation_id: &'a str,
        obligation_kind: ObligationKind,
        formula_hash: &'a str,
        verifier: &'a str,
        status: Status,
        kind: &'a CertKind,
    }
    #[derive(Serialize)]
    struct CertIdPayload<'a> {
        schema: u32,
        snapshot_hash: &'a str,
        function_id: &'a str,
        entity_revision: &'a str,
        obligation_id: &'a str,
        obligation_kind: ObligationKind,
        formula_hash: &'a str,
        verifier: &'a str,
        status: Status,
        kind: &'a CertKind,
        witness_digest: &'a str,
    }

    cert.witness_digest = sha256_domain(
        b"verent:witness:1\0",
        &WitnessPayload {
            schema: cert.schema,
            snapshot_hash: &cert.snapshot_hash,
            function_id: &cert.function_id,
            entity_revision: &cert.entity_revision,
            obligation_id: &cert.obligation_id,
            obligation_kind: cert.obligation_kind,
            formula_hash: &cert.formula_hash,
            verifier: &cert.verifier,
            status: cert.status,
            kind: &cert.kind,
        },
    );
    cert.certificate_id = sha256_domain(
        b"verent:cert:1\0",
        &CertIdPayload {
            schema: cert.schema,
            snapshot_hash: &cert.snapshot_hash,
            function_id: &cert.function_id,
            entity_revision: &cert.entity_revision,
            obligation_id: &cert.obligation_id,
            obligation_kind: cert.obligation_kind,
            formula_hash: &cert.formula_hash,
            verifier: &cert.verifier,
            status: cert.status,
            kind: &cert.kind,
            witness_digest: &cert.witness_digest,
        },
    );
}

#[test]
fn forged_rehashed_certs_and_verify_certificate_with_options() {
    // 1. Forged re-hashed L1 ExhaustiveFiniteDomain cert on window.window_sum -> FAILED.
    let w4 = load_example("w4_window.vrn", "w4_window.manifest.json");
    let sum_id = id_of(&w4, "window", "window_sum");
    let mut forged_l1 =
        emit_certificates(&w4, &sum_id, &builtin_opts()).expect("L1 certs")[0].clone();
    forged_l1.status = Status::Verified;
    forged_l1.verifier = "verent-exact:1".into();
    forged_l1.kind = CertKind::ExhaustiveFiniteDomain {
        domain_size: 16,
        checked_inputs: 16,
    };
    rehash_cert(&mut forged_l1);
    let r_l1 = verify_certificate(&w4, &forged_l1).expect("verify forged L1 cert");
    assert!(!r_l1.valid);
    assert_eq!(r_l1.status, "FAILED", "{r_l1:?}");

    // 2. Forged re-hashed verifier string on adc_to_mv -> FAILED.
    let adc = load_example("adc_verified.vrn", "adc_verified.manifest.json");
    let adc_id = id_of(&adc, "metrology", "adc_to_mv");
    let adc_certs = emit_certificates(&adc, &adc_id, &builtin_opts()).expect("ADC certs");
    let exhaustive_cert = adc_certs
        .iter()
        .find(|c| {
            matches!(
                c.kind,
                CertKind::ExhaustiveFiniteDomain {
                    domain_size: 4096,
                    checked_inputs: 4096
                }
            )
        })
        .expect("expected 4096-input ExhaustiveFiniteDomain cert for adc_to_mv");

    let mut forged_ver = exhaustive_cert.clone();
    forged_ver.verifier = "forged-solver:99".into();
    rehash_cert(&mut forged_ver);
    let r_ver = verify_certificate(&adc, &forged_ver).expect("verify forged verifier cert");
    assert!(!r_ver.valid);
    assert_eq!(r_ver.status, "FAILED", "{r_ver:?}");

    // 3. verify_certificate_with_options honors max_exact_domain.
    let opts_ok = VerifyOptions {
        max_exact_domain: 4096,
        ..VerifyOptions::default()
    };
    let r_ok = verify_certificate_with_options(&adc, exhaustive_cert, &opts_ok)
        .expect("verify with max_exact_domain=4096");
    assert!(r_ok.valid, "{r_ok:?}");
    assert_eq!(r_ok.status, "VALID");

    let opts_low = VerifyOptions {
        max_exact_domain: 100,
        ..VerifyOptions::default()
    };
    let r_low = verify_certificate_with_options(&adc, exhaustive_cert, &opts_low)
        .expect("verify with max_exact_domain=100");
    assert!(!r_low.valid, "{r_low:?}");
    assert_eq!(r_low.status, "FAILED");
}
