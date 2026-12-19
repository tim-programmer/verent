//! Command-line parsing and execution for `verent verify`, `replay`, and `check-evidence`.

use std::ffi::OsString;
use std::path::PathBuf;
use verent::{
    check_evidence, replay_counterexample, verify_function, Counterexample, Diagnostic, Evidence,
    Snapshot, SolverOption, Status, VerifyOptions, VerifyReport,
};

#[derive(Debug, PartialEq, Eq)]
pub struct VerifyInvocation<'a> {
    pub module: &'a str,
    pub function: &'a str,
    pub options: VerifyOptions,
}

fn diagnostic(code: &str, path: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        path: path.into(),
        message: message.into(),
        entity: None,
    }
}

fn text<'a>(value: &'a OsString, path: &str) -> Result<&'a str, Diagnostic> {
    value
        .to_str()
        .ok_or_else(|| diagnostic("decode", path, "argument is not UTF-8"))
}

pub fn parse_verify_invocation(args: &[OsString]) -> Result<VerifyInvocation<'_>, Diagnostic> {
    let (target, rest) = args
        .split_first()
        .ok_or_else(|| diagnostic("usage", "/verify/function", "missing MODULE.FUNCTION"))?;
    let target = text(target, "/verify/function")?;
    let (module, function) = target
        .split_once('.')
        .filter(|(m, f)| !m.is_empty() && !f.is_empty() && !f.contains('.'))
        .ok_or_else(|| {
            diagnostic(
                "usage",
                "/verify/function",
                "expected a qualified name of the form MODULE.FUNCTION",
            )
        })?;

    let mut options = VerifyOptions::default();
    let mut seen_solver = false;
    let mut seen_timeout = false;
    let mut i = 0;
    while i < rest.len() {
        let flag = text(&rest[i], "/verify/args")?;
        match flag {
            "--solver" => {
                if seen_solver {
                    return Err(diagnostic(
                        "usage",
                        "/verify/solver",
                        "duplicate --solver flag",
                    ));
                }
                let Some(val) = rest.get(i + 1) else {
                    return Err(diagnostic(
                        "usage",
                        "/verify/solver",
                        "--solver requires a path",
                    ));
                };
                if val.is_empty() {
                    return Err(diagnostic(
                        "usage",
                        "/verify/solver",
                        "--solver path cannot be empty",
                    ));
                }
                options.solver = SolverOption::SmtLib(PathBuf::from(val));
                seen_solver = true;
                i += 2;
            }
            "--timeout-ms" => {
                if seen_timeout {
                    return Err(diagnostic(
                        "usage",
                        "/verify/timeout_ms",
                        "duplicate --timeout-ms flag",
                    ));
                }
                let Some(val) = rest.get(i + 1) else {
                    return Err(diagnostic(
                        "usage",
                        "/verify/timeout_ms",
                        "--timeout-ms requires a value",
                    ));
                };
                let ms_str = text(val, "/verify/timeout_ms")?;
                options.timeout_ms = parse_u64_decimal(ms_str, "/verify/timeout_ms")?;
                seen_timeout = true;
                i += 2;
            }
            other => {
                return Err(diagnostic(
                    "usage",
                    "/verify/args",
                    format!("unexpected argument {other:?}"),
                ));
            }
        }
    }

    Ok(VerifyInvocation {
        module,
        function,
        options,
    })
}

fn parse_u64_decimal(text: &str, path: &str) -> Result<u64, Diagnostic> {
    let valid = match text.as_bytes() {
        [b'0'] => true,
        [first, rest @ ..] => (b'1'..=b'9').contains(first) && rest.iter().all(u8::is_ascii_digit),
        [] => false,
    };
    if !valid {
        return Err(diagnostic(
            "usage",
            path,
            "timeout must be a canonical unsigned decimal",
        ));
    }
    text.parse()
        .map_err(|_| diagnostic("usage", path, "timeout exceeds the u64 range"))
}

pub fn run_verify(
    snapshot: &Snapshot,
    args: &[OsString],
) -> Result<(VerifyReport, bool), Diagnostic> {
    let invocation = parse_verify_invocation(args)?;
    let fn_id = snapshot
        .resolve(invocation.module, invocation.function)
        .ok_or_else(|| {
            diagnostic(
                "unknown_reference",
                "/verify/function",
                format!(
                    "no function {}.{} in snapshot",
                    invocation.module, invocation.function
                ),
            )
        })?;
    let report = verify_function(snapshot, fn_id, &invocation.options)?;
    let all_ok = report
        .obligations
        .iter()
        .all(|o| o.status == Status::Verified && !o.vacuous);
    Ok((report, all_ok))
}

#[derive(serde::Serialize)]
pub struct ReplayOutput {
    pub confirmed: bool,
    pub counterexample: Option<Counterexample>,
}

pub fn run_replay(snapshot: &Snapshot, bytes: &[u8]) -> Result<(ReplayOutput, bool), Diagnostic> {
    let counterexample = if let Ok(evidence) = serde_json::from_slice::<Evidence>(bytes) {
        evidence.counterexample
    } else if let Ok(ce) = serde_json::from_slice::<Counterexample>(bytes) {
        Some(ce)
    } else {
        return Err(diagnostic(
            "decode",
            "/replay",
            "input JSON must be an Evidence or Counterexample record",
        ));
    };

    let confirmed = match &counterexample {
        Some(ce) => replay_counterexample(snapshot, ce)?,
        None => false,
    };
    Ok((
        ReplayOutput {
            confirmed,
            counterexample,
        },
        confirmed,
    ))
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub enum CheckEvidenceOutput {
    Single {
        id: String,
        status: Status,
        stale: bool,
    },
    Report {
        snapshot_hash: String,
        function: String,
        stale: bool,
        obligations: Vec<ObligationStatus>,
    },
}

#[derive(serde::Serialize)]
pub struct ObligationStatus {
    pub id: String,
    pub status: Status,
}

pub fn run_check_evidence(
    snapshot: &Snapshot,
    bytes: &[u8],
) -> Result<(CheckEvidenceOutput, bool), Diagnostic> {
    if let Ok(report) = serde_json::from_slice::<VerifyReport>(bytes) {
        let mut stale = false;
        let mut obligations = Vec::with_capacity(report.obligations.len());
        for ev in &report.obligations {
            let status = check_evidence(snapshot, ev);
            if status == Status::Stale {
                stale = true;
            }
            obligations.push(ObligationStatus {
                id: ev.id.clone(),
                status,
            });
        }
        return Ok((
            CheckEvidenceOutput::Report {
                snapshot_hash: report.snapshot_hash,
                function: report.function,
                stale,
                obligations,
            },
            !stale,
        ));
    }

    if let Ok(ev) = serde_json::from_slice::<Evidence>(bytes) {
        let status = check_evidence(snapshot, &ev);
        let stale = status == Status::Stale;
        return Ok((
            CheckEvidenceOutput::Single {
                id: ev.id,
                status,
                stale,
            },
            !stale,
        ));
    }

    Err(diagnostic(
        "decode",
        "/check-evidence",
        "input JSON must be an Evidence or VerifyReport record",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn parse_verify_flags_in_any_order() {
        let args = os(&["m.f"]);
        let inv = parse_verify_invocation(&args).unwrap();
        assert_eq!((inv.module, inv.function), ("m", "f"));
        assert_eq!(inv.options, VerifyOptions::default());

        let args = os(&["m.f", "--timeout-ms", "1200", "--solver", "/usr/bin/z3"]);
        let inv = parse_verify_invocation(&args).unwrap();
        assert_eq!(inv.options.timeout_ms, 1200);
        assert_eq!(
            inv.options.solver,
            SolverOption::SmtLib(PathBuf::from("/usr/bin/z3"))
        );
    }

    #[test]
    fn parse_verify_rejects_bad_flags() {
        for bad in [
            vec![],
            vec!["f"],
            vec!["m.f", "--solver"],
            vec!["m.f", "--timeout-ms"],
            vec!["m.f", "--timeout-ms", "-1"],
            vec!["m.f", "--solver", "a", "--solver", "b"],
            vec!["m.f", "--unknown"],
        ] {
            assert_eq!(
                parse_verify_invocation(&os(&bad)).unwrap_err().code,
                "usage"
            );
        }
    }

    #[test]
    fn verify_replay_and_check_evidence_cli_helpers() {
        let broken = verent::import_source(
            "module m; fn f(x: u8) -> u8 ensures result == 1u8 { return 0u8; }",
            None,
        )
        .unwrap();
        let (report, ok) = run_verify(&broken, &os(&["m.f"])).unwrap();
        assert!(!ok);
        let post = report
            .obligations
            .iter()
            .find(|o| o.kind == verent::ObligationKind::Postcondition)
            .unwrap();

        let ev_bytes = serde_json::to_vec(post).unwrap();
        let (replay_out, confirmed) = run_replay(&broken, &ev_bytes).unwrap();
        assert!(confirmed);
        assert!(replay_out.confirmed);

        let ce_bytes = serde_json::to_vec(post.counterexample.as_ref().unwrap()).unwrap();
        let (_, confirmed_raw) = run_replay(&broken, &ce_bytes).unwrap();
        assert!(confirmed_raw);

        let report_bytes = serde_json::to_vec(&report).unwrap();
        let (_, fresh_report) = run_check_evidence(&broken, &report_bytes).unwrap();
        assert!(fresh_report);

        let fixed = verent::import_source(
            "module m; fn f(x: u8) -> u8 ensures result == 1u8 { return 1u8; }",
            None,
        )
        .unwrap();
        let (_, fresh_after_edit) = run_check_evidence(&fixed, &report_bytes).unwrap();
        assert!(!fresh_after_edit);
        let (_, confirmed_after_edit) = run_replay(&fixed, &ev_bytes).unwrap();
        assert!(!confirmed_after_edit);
    }
}
