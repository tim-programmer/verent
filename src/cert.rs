//! Deterministic proof certificates and independent verification (M10).

use crate::model::{Diagnostic, Function, Primitive, TypeRef};
use crate::snapshot::Snapshot;
use crate::verify::{function_uses_l1, verify_function, ObligationKind, Status, VerifyOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CertKind {
    ExhaustiveFiniteDomain {
        domain_size: u64,
        checked_inputs: u64,
    },
    IntervalSoundness,
    Unverified {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofCertificate {
    pub schema: u32,
    pub certificate_id: String,
    pub snapshot_hash: String,
    pub function_id: String,
    pub entity_revision: String,
    pub obligation_id: String,
    pub obligation_kind: ObligationKind,
    pub formula_hash: String,
    pub verifier: String,
    pub status: Status,
    pub kind: CertKind,
    pub witness_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertCheckResult {
    pub valid: bool,
    pub status: String,
    pub reason: Option<String>,
}

fn find_function<'a>(
    snapshot: &'a Snapshot,
    function_id: &str,
) -> Result<&'a Function, Diagnostic> {
    let functions = &snapshot.program().functions;
    let idx = functions
        .binary_search_by(|f| f.id.as_str().cmp(function_id))
        .map_err(|_| {
            Diagnostic::new(
                "unknown_reference",
                "/function",
                format!("unknown function ID {function_id}"),
                Some(function_id),
            )
        })?;
    Ok(&functions[idx])
}

fn finite_domain_size(snapshot: &Snapshot, function: &Function) -> Option<u64> {
    if function_uses_l1(snapshot, function) {
        return None;
    }
    let mut total: u128 = 1;
    let types = &snapshot.program().types;
    for param in &function.params {
        let size: u128 = match &param.ty {
            TypeRef::Primitive(Primitive::Bool) => 2,
            TypeRef::Primitive(Primitive::Unit) => 1,
            TypeRef::Primitive(p) => {
                let (min, max) = p.integer_bounds()?;
                u128::try_from(max - min + 1).ok()?
            }
            TypeRef::Named(tid) => {
                let idx = types.binary_search_by(|t| t.id.as_str().cmp(tid)).ok()?;
                let td = &types[idx];
                if let Some(bounds) = &td.bounds {
                    let min: i128 = bounds.min.parse().ok()?;
                    let max: i128 = bounds.max.parse().ok()?;
                    u128::try_from(max - min + 1).ok()?
                } else {
                    match td.repr {
                        Primitive::Bool => 2,
                        Primitive::Unit => 1,
                        p => {
                            let (min, max) = p.integer_bounds()?;
                            u128::try_from(max - min + 1).ok()?
                        }
                    }
                }
            }
        };
        total = total.checked_mul(size)?;
    }
    u64::try_from(total).ok()
}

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

fn sha256_domain(domain: &[u8], payload: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(payload).expect("serializable certificate payload");
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(&bytes);
    format!("{:x}", hasher.finalize())
}

fn compute_witness_digest(cert: &ProofCertificate) -> String {
    sha256_domain(
        b"verent:witness:1\0",
        &WitnessPayload {
            schema: 1,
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
    )
}

fn compute_certificate_id(cert: &ProofCertificate) -> String {
    sha256_domain(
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
    )
}

pub fn emit_certificates(
    snapshot: &Snapshot,
    function_id: &str,
    opts: &VerifyOptions,
) -> Result<Vec<ProofCertificate>, Diagnostic> {
    let function = find_function(snapshot, function_id)?;
    let domain_size = finite_domain_size(snapshot, function);
    let report = verify_function(snapshot, function_id, opts)?;
    let mut certs = Vec::with_capacity(report.obligations.len());

    for ev in report.obligations {
        let kind = if ev.status == Status::Verified {
            match domain_size {
                Some(d)
                    if ev.verifier.starts_with("verent-exact") && d <= opts.max_exact_domain =>
                {
                    CertKind::ExhaustiveFiniteDomain {
                        domain_size: d,
                        checked_inputs: d,
                    }
                }
                _ => CertKind::IntervalSoundness,
            }
        } else {
            CertKind::Unverified {
                reason: ev.detail.clone(),
            }
        };
        let mut cert = ProofCertificate {
            schema: 1,
            certificate_id: String::new(),
            snapshot_hash: ev.snapshot_hash,
            function_id: ev.function,
            entity_revision: ev.entity_revision,
            obligation_id: ev.id,
            obligation_kind: ev.kind,
            formula_hash: ev.formula_hash,
            verifier: ev.verifier,
            status: ev.status,
            kind,
            witness_digest: String::new(),
        };
        cert.witness_digest = compute_witness_digest(&cert);
        cert.certificate_id = compute_certificate_id(&cert);
        certs.push(cert);
    }
    Ok(certs)
}

pub fn verify_certificate(
    snapshot: &Snapshot,
    cert: &ProofCertificate,
) -> Result<CertCheckResult, Diagnostic> {
    verify_certificate_with_options(snapshot, cert, &VerifyOptions::default())
}

pub fn verify_certificate_with_options(
    snapshot: &Snapshot,
    cert: &ProofCertificate,
    opts: &VerifyOptions,
) -> Result<CertCheckResult, Diagnostic> {
    if cert.schema != 1 {
        return Ok(CertCheckResult {
            valid: false,
            status: "TAMPERED".into(),
            reason: Some(format!("unsupported certificate schema {}", cert.schema)),
        });
    }

    let expected_witness = compute_witness_digest(cert);
    if cert.witness_digest != expected_witness {
        return Ok(CertCheckResult {
            valid: false,
            status: "TAMPERED".into(),
            reason: Some("witness_digest mismatch".into()),
        });
    }
    let expected_id = compute_certificate_id(cert);
    if cert.certificate_id != expected_id {
        return Ok(CertCheckResult {
            valid: false,
            status: "TAMPERED".into(),
            reason: Some("certificate_id mismatch".into()),
        });
    }

    if cert.snapshot_hash != snapshot.hash()
        || snapshot.revision(&cert.function_id) != Some(cert.entity_revision.as_str())
    {
        return Ok(CertCheckResult {
            valid: false,
            status: "STALE".into(),
            reason: Some(
                "certificate snapshot_hash or entity_revision does not match snapshot".into(),
            ),
        });
    }

    let Ok(function) = find_function(snapshot, &cert.function_id) else {
        return Ok(CertCheckResult {
            valid: false,
            status: "STALE".into(),
            reason: Some("target function missing in snapshot".into()),
        });
    };

    let report = verify_function(snapshot, &cert.function_id, opts)?;
    let Some(ev) = report
        .obligations
        .iter()
        .find(|o| o.id == cert.obligation_id)
    else {
        return Ok(CertCheckResult {
            valid: false,
            status: "STALE".into(),
            reason: Some("obligation missing in snapshot".into()),
        });
    };

    if ev.kind != cert.obligation_kind || ev.formula_hash != cert.formula_hash {
        return Ok(CertCheckResult {
            valid: false,
            status: "STALE".into(),
            reason: Some("obligation formula_hash or kind changed".into()),
        });
    }

    if cert.status != Status::Verified || matches!(cert.kind, CertKind::Unverified { .. }) {
        return Ok(CertCheckResult {
            valid: false,
            status: "UNVERIFIED".into(),
            reason: Some("certificate records an unverified obligation".into()),
        });
    }

    if ev.status != Status::Verified {
        return Ok(CertCheckResult {
            valid: false,
            status: "FAILED".into(),
            reason: Some(format!(
                "independent re-verification returned {:?}",
                ev.status
            )),
        });
    }

    if cert.verifier != ev.verifier {
        return Ok(CertCheckResult {
            valid: false,
            status: "FAILED".into(),
            reason: Some(format!(
                "certificate verifier {:?} does not match re-verification verifier {:?}",
                cert.verifier, ev.verifier
            )),
        });
    }

    if let CertKind::ExhaustiveFiniteDomain {
        domain_size,
        checked_inputs,
    } = cert.kind
    {
        let actual_domain = finite_domain_size(snapshot, function);
        if actual_domain != Some(domain_size)
            || checked_inputs != domain_size
            || !ev.verifier.starts_with("verent-exact")
            || domain_size > opts.max_exact_domain
        {
            return Ok(CertCheckResult {
                valid: false,
                status: "FAILED".into(),
                reason: Some(
                    "exhaustive finite domain claim does not match verified domain".into(),
                ),
            });
        }
    }

    Ok(CertCheckResult {
        valid: true,
        status: "VALID".into(),
        reason: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;

    #[test]
    fn finite_domain_certificates_verify_and_detect_tamper_stale_and_l1_unverified() {
        let src = include_str!("../examples/adc_verified.vrn");
        let manifest = include_bytes!("../examples/adc_verified.manifest.json");
        let snap = import_source(src, Some(manifest)).unwrap();
        let fn_id = snap.resolve("metrology", "adc_to_mv").unwrap();

        let certs = emit_certificates(&snap, fn_id, &VerifyOptions::default()).unwrap();
        assert_eq!(certs.len(), 8);
        for cert in &certs {
            assert_eq!(cert.status, Status::Verified);
            assert_eq!(
                cert.kind,
                CertKind::ExhaustiveFiniteDomain {
                    domain_size: 4096,
                    checked_inputs: 4096,
                }
            );
            let res = verify_certificate(&snap, cert).unwrap();
            assert!(res.valid);
            assert_eq!(res.status, "VALID");
        }

        // Tamper certificate field without recomputing digest -> TAMPERED
        let mut tampered = certs[0].clone();
        tampered.verifier = "forged".into();
        let res = verify_certificate(&snap, &tampered).unwrap();
        assert!(!res.valid);
        assert_eq!(res.status, "TAMPERED");

        // Recompute hashes with forged domain -> FAILED
        let mut forged = certs[0].clone();
        forged.kind = CertKind::ExhaustiveFiniteDomain {
            domain_size: 10,
            checked_inputs: 10,
        };
        forged.witness_digest = compute_witness_digest(&forged);
        forged.certificate_id = compute_certificate_id(&forged);
        let res = verify_certificate(&snap, &forged).unwrap();
        assert!(!res.valid);
        assert_eq!(res.status, "FAILED");

        // Stale snapshot -> STALE
        let other = import_source(
            "module metrology; type Adc12 = u16 where 0 <= value <= 4095; fn adc_to_mv(sample: Adc12) -> u32 { return 0u32; }",
            None,
        )
        .unwrap();
        let res = verify_certificate(&other, &certs[0]).unwrap();
        assert!(!res.valid);
        assert_eq!(res.status, "STALE");

        // L1 function emits Unverified certificates and verify_certificate returns UNVERIFIED
        let l1_src = include_str!("../examples/w4_window.vrn");
        let l1_manifest = include_bytes!("../examples/w4_window.manifest.json");
        let l1_snap = import_source(l1_src, Some(l1_manifest)).unwrap();
        let sum_id = l1_snap.resolve("window", "window_sum").unwrap();
        let l1_certs = emit_certificates(&l1_snap, sum_id, &VerifyOptions::default()).unwrap();
        assert!(!l1_certs.is_empty());
        for c in &l1_certs {
            assert_eq!(c.status, Status::Unknown);
            assert!(matches!(c.kind, CertKind::Unverified { .. }));
            let check = verify_certificate(&l1_snap, c).unwrap();
            assert!(!check.valid);
            assert_eq!(check.status, "UNVERIFIED");
        }

        // Custom options mismatch: cert claims ExhaustiveFiniteDomain (4096) but verified with max_exact_domain: 16 -> FAILED
        let res = verify_certificate_with_options(
            &snap,
            &certs[0],
            &VerifyOptions {
                max_exact_domain: 16,
                ..VerifyOptions::default()
            },
        )
        .unwrap();
        assert!(!res.valid);
        assert_eq!(res.status, "FAILED");
    }
}
