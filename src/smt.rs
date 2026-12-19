//! Pure-Rust SMT-LIB 2 (`QF_BV`) encoder and bounded subprocess adapter.

use crate::model::*;
use crate::snapshot::Snapshot;
use crate::verify::{ObligationKind, ObligationSpec, Status};
use crate::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const MAX_SMT_VARS: usize = 100_000;
const MAX_SEXP_DEPTH: usize = 64;

#[derive(Debug)]
pub(crate) enum SmtOutcome {
    Unsat { verifier: String },
    Sat { args: Vec<Value>, verifier: String },
    Unknown { verifier: String, detail: String },
}

pub fn emit_smt2(
    snapshot: &Snapshot,
    function_id: &str,
    obligation_id: &str,
) -> Result<String, Diagnostic> {
    let function = find_function(snapshot, function_id)?;
    let obligations = crate::verify::obligations_for_function(function);
    let spec = obligations
        .into_iter()
        .find(|spec| spec.id == obligation_id)
        .ok_or_else(|| {
            Diagnostic::new(
                "unknown_reference",
                "/obligation",
                format!("unknown obligation ID {obligation_id}"),
                Some(function_id),
            )
        })?;
    emit_obligation_smt2(snapshot, function, &spec)
}

pub(crate) fn find_function<'a>(
    snapshot: &'a Snapshot,
    function_id: &str,
) -> Result<&'a Function, Diagnostic> {
    let functions = &snapshot.program().functions;
    let index = functions
        .binary_search_by(|function| function.id.as_str().cmp(function_id))
        .map_err(|_| {
            Diagnostic::new(
                "unknown_reference",
                "/function",
                format!("unknown function ID {function_id}"),
                Some(function_id),
            )
        })?;
    Ok(&functions[index])
}

pub(crate) fn solve_with_smtlib(
    snapshot: &Snapshot,
    function: &Function,
    spec: &ObligationSpec,
    solver_path: &Path,
    timeout_ms: u64,
) -> SmtOutcome {
    let binary_name = solver_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| solver_path.to_string_lossy().into_owned());
    let verifier = format!("smtlib:{binary_name}");

    let smt2 = match emit_obligation_smt2(snapshot, function, spec) {
        Ok(script) => script,
        Err(err) => {
            return SmtOutcome::Unknown {
                verifier,
                detail: format!("SMT encoding failed: {}", err.message),
            }
        }
    };

    let mut command = Command::new(solver_path);
    if solver_path.file_stem().and_then(|s| s.to_str()) == Some("z3") {
        command.args(["-smt2", "-in"]);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            return SmtOutcome::Unknown {
                verifier,
                detail: format!(
                    "failed to invoke SMT solver {}: {err}",
                    solver_path.display()
                ),
            }
        }
    };

    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let writer = thread::spawn(move || {
        if let Some(mut stdin) = stdin.take() {
            let _ = stdin.write_all(smt2.as_bytes());
        }
    });
    let stdout_handle = thread::spawn(move || -> String {
        let mut buf = Vec::new();
        if let Some(out) = stdout {
            let _ = out.take(1024 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let stderr_handle = thread::spawn(move || -> String {
        let mut buf = Vec::new();
        if let Some(err) = stderr {
            let _ = err.take(64 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let Some(exit_status) = status else {
        // Do not join I/O threads on timeout: killing the direct child (e.g. a
        // shell wrapper) may leave a grandchild holding stdout/stderr pipes open,
        // and grandchild cleanup is best-effort without process-group kill.
        return SmtOutcome::Unknown {
            verifier,
            detail: format!("SMT solver exceeded {timeout_ms} ms deadline"),
        };
    };

    let _ = writer.join();
    let stdout_text = stdout_handle.join().unwrap_or_default();
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if !exit_status.success() {
        let detail = if stderr_text.trim().is_empty() {
            format!("SMT solver exited with status {exit_status}")
        } else {
            format!(
                "SMT solver exited with status {exit_status}: {}",
                stderr_text.trim()
            )
        };
        return SmtOutcome::Unknown { verifier, detail };
    }

    parse_solver_output(snapshot, function, spec.kind, &stdout_text, verifier)
}

pub(crate) fn status_from_smt_outcome(
    kind: ObligationKind,
    outcome: SmtOutcome,
    replay_check: impl FnOnce(
        &[Value],
    ) -> Option<(Status, Option<crate::verify::Counterexample>, String)>,
) -> (
    Status,
    Option<crate::verify::Counterexample>,
    String,
    String,
) {
    match outcome {
        SmtOutcome::Unsat { verifier } => {
            let status = if kind == ObligationKind::PreconditionSat {
                Status::Disproved
            } else {
                Status::Verified
            };
            let detail = if status == Status::Disproved {
                "SMT solver proved preconditions unsatisfiable (unsat)".into()
            } else {
                "SMT solver proved obligation (unsat)".into()
            };
            (status, None, verifier, detail)
        }
        SmtOutcome::Sat { args, verifier } => {
            if kind == ObligationKind::PreconditionSat {
                (
                    Status::Verified,
                    None,
                    verifier,
                    "SMT solver found satisfying precondition inputs (sat)".into(),
                )
            } else if let Some((status, ce, detail)) = replay_check(&args) {
                (status, ce, verifier, detail)
            } else {
                (
                    Status::Unknown,
                    None,
                    verifier,
                    "SMT solver returned sat, but counterexample failed replay".into(),
                )
            }
        }
        SmtOutcome::Unknown { verifier, detail } => (Status::Unknown, None, verifier, detail),
    }
}

fn parse_solver_output(
    snapshot: &Snapshot,
    function: &Function,
    kind: ObligationKind,
    output: &str,
    verifier: String,
) -> SmtOutcome {
    let mut lines = output.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(first) = lines.next() else {
        return SmtOutcome::Unknown {
            verifier,
            detail: "SMT solver produced empty output".into(),
        };
    };
    match first {
        "unsat" => SmtOutcome::Unsat { verifier },
        "unknown" => SmtOutcome::Unknown {
            verifier,
            detail: "SMT solver returned unknown".into(),
        },
        "sat" => {
            if kind == ObligationKind::PreconditionSat || function.params.is_empty() {
                return SmtOutcome::Sat {
                    args: Vec::new(),
                    verifier,
                };
            }
            let rest: String = lines.collect::<Vec<_>>().join("\n");
            match parse_get_value(snapshot, function, &rest) {
                Some(args) => SmtOutcome::Sat { args, verifier },
                None => SmtOutcome::Unknown {
                    verifier,
                    detail: "failed to parse SMT solver model from get-value".into(),
                },
            }
        }
        other => SmtOutcome::Unknown {
            verifier,
            detail: format!("unexpected SMT solver response: {other}"),
        },
    }
}

fn emit_obligation_smt2(
    snapshot: &Snapshot,
    function: &Function,
    spec: &ObligationSpec,
) -> Result<String, Diagnostic> {
    if crate::verify::function_uses_l1(snapshot, function) {
        return Err(Diagnostic::new(
            "unsupported",
            "/function",
            "SMT-LIB 2 encoding is not yet supported for schema 4 L1 functions",
            Some(&function.id),
        ));
    }
    let mut enc = Encoder::new(snapshot);
    enc.lines.push("(set-logic QF_BV)".into());

    let mut param_env = BTreeMap::new();
    let mut param_smt_names = Vec::with_capacity(function.params.len());
    for (idx, param) in function.params.iter().enumerate() {
        let prim = resolve_primitive(snapshot, &param.ty);
        let smt_name = format!("p_{idx}");
        enc.lines
            .push(format!("(declare-const {smt_name} {})", smt_sort(prim)));
        if prim == Primitive::Unit {
            enc.lines.push(format!("(assert (= {smt_name} true))"));
        } else if let Some(bounds_cond) = encode_bounds_cond(snapshot, &param.ty, prim, &smt_name) {
            enc.lines.push(format!("(assert {bounds_cond})"));
        }
        param_env.insert(param.id.as_str(), (smt_name.clone(), prim));
        param_smt_names.push((smt_name, prim));
    }

    let mut req_encoded = Vec::with_capacity(function.requires.len());
    for pred in &function.requires {
        req_encoded.push(enc.encode_pred(pred, &param_env, None)?);
    }

    match spec.kind {
        ObligationKind::PredicateSafety => {
            let id = &spec.id;
            let idx = spec.index.expect("predicate safety index");
            if id.contains(":requires:") {
                let mut guards = Vec::new();
                for (val, safe) in req_encoded.iter().take(idx) {
                    guards.push(safe.clone());
                    guards.push(val.clone());
                }
                let target_safe = &req_encoded[idx].1;
                guards.push(format!("(not {target_safe})"));
                enc.assert_all(&guards);
            } else {
                let mut guards = all_req_guards(&req_encoded);
                let (res_val, res_safe, res_prim) =
                    enc.encode_function_body(function, &param_env)?;
                guards.push(res_safe);
                let ens_encoded = enc.encode_pred(
                    &function.ensures[idx],
                    &param_env,
                    Some((&res_val, res_prim)),
                )?;
                guards.push(format!("(not {})", ens_encoded.1));
                enc.assert_all(&guards);
            }
        }
        ObligationKind::PreconditionSat => {
            let guards = all_req_guards(&req_encoded);
            enc.assert_all(&guards);
        }
        ObligationKind::Safety => {
            let mut guards = all_req_guards(&req_encoded);
            let (_, body_safe, _) = enc.encode_function_body(function, &param_env)?;
            guards.push(format!("(not {body_safe})"));
            enc.assert_all(&guards);
        }
        ObligationKind::Postcondition => {
            let idx = spec.index.expect("postcondition index");
            let mut guards = all_req_guards(&req_encoded);
            let (res_val, body_safe, res_prim) = enc.encode_function_body(function, &param_env)?;
            guards.push(body_safe);
            let (ens_val, ens_safe) = enc.encode_pred(
                &function.ensures[idx],
                &param_env,
                Some((&res_val, res_prim)),
            )?;
            guards.push(ens_safe);
            guards.push(format!("(not {ens_val})"));
            enc.assert_all(&guards);
        }
    }

    enc.lines.push("(check-sat)".into());
    let get_value_names: Vec<_> = param_smt_names
        .iter()
        .filter(|(_, prim)| *prim != Primitive::Unit)
        .map(|(name, _)| name.as_str())
        .collect();
    if !get_value_names.is_empty() {
        enc.lines
            .push(format!("(get-value ({}))", get_value_names.join(" ")));
    }
    Ok(enc.lines.join("\n") + "\n")
}

fn all_req_guards(reqs: &[(String, String)]) -> Vec<String> {
    let mut guards = Vec::with_capacity(reqs.len() * 2);
    for (val, safe) in reqs {
        guards.push(safe.clone());
        guards.push(val.clone());
    }
    guards
}

struct Encoder<'a> {
    snapshot: &'a Snapshot,
    lines: Vec<String>,
    next_var: usize,
}

impl<'a> Encoder<'a> {
    fn new(snapshot: &'a Snapshot) -> Self {
        Self {
            snapshot,
            lines: Vec::new(),
            next_var: 0,
        }
    }

    fn fresh(&mut self, prefix: &str) -> Result<String, Diagnostic> {
        if self.next_var >= MAX_SMT_VARS {
            return Err(Diagnostic::new(
                "resource_limit",
                "/smt",
                "SMT encoding exceeded node limit",
                None,
            ));
        }
        let id = self.next_var;
        self.next_var += 1;
        Ok(format!("{prefix}_{id}"))
    }

    fn define_val(&mut self, prefix: &str, sort: &str, expr: &str) -> Result<String, Diagnostic> {
        let name = self.fresh(prefix)?;
        self.lines.push(format!("(declare-const {name} {sort})"));
        self.lines.push(format!("(assert (= {name} {expr}))"));
        Ok(name)
    }

    fn assert_all(&mut self, guards: &[String]) {
        if guards.is_empty() {
            self.lines.push("(assert true)".into());
        } else if guards.len() == 1 {
            self.lines.push(format!("(assert {})", guards[0]));
        } else {
            self.lines
                .push(format!("(assert (and {}))", guards.join(" ")));
        }
    }

    fn encode_function_body(
        &mut self,
        function: &Function,
        param_env: &BTreeMap<&str, (String, Primitive)>,
    ) -> Result<(String, String, Primitive), Diagnostic> {
        let mut locals = param_env.clone();
        let mut safe_guards = Vec::new();
        for stmt in &function.body {
            match stmt {
                Stmt::Let { binding, value } => {
                    let (val, val_safe, prim) = self.encode_expr(value, &locals)?;
                    safe_guards.push(val_safe);
                    if let Some(bounds) = encode_bounds_cond(self.snapshot, &binding.ty, prim, &val)
                    {
                        safe_guards.push(bounds);
                    }
                    locals.insert(binding.id.as_str(), (val, prim));
                }
                Stmt::ForRange { .. } => {
                    return Err(Diagnostic::new(
                        "unsupported",
                        "/function",
                        "SMT-LIB 2 encoding is not yet supported for schema 4 L1 functions",
                        None,
                    ));
                }
                Stmt::Return(expr) => {
                    let (val, val_safe, prim) = self.encode_expr(expr, &locals)?;
                    safe_guards.push(val_safe);
                    if let Some(bounds) =
                        encode_bounds_cond(self.snapshot, &function.result, prim, &val)
                    {
                        safe_guards.push(bounds);
                    }
                    let all_safe = conjoin_smt(&safe_guards);
                    let safe_name = self.define_val("body_safe", "Bool", &all_safe)?;
                    return Ok((val, safe_name, prim));
                }
            }
        }
        unreachable!("validated function ends in return")
    }

    fn encode_pred(
        &mut self,
        pred: &Pred,
        params: &BTreeMap<&str, (String, Primitive)>,
        result: Option<(&str, Primitive)>,
    ) -> Result<(String, String), Diagnostic> {
        self.encode_pred_typed(pred, params, result)
            .map(|(v, s, _)| (v, s))
    }

    fn encode_pred_typed(
        &mut self,
        pred: &Pred,
        params: &BTreeMap<&str, (String, Primitive)>,
        result: Option<(&str, Primitive)>,
    ) -> Result<(String, String, Primitive), Diagnostic> {
        match pred {
            Pred::Param(id) => {
                let (name, prim) = &params[id.as_str()];
                Ok((name.clone(), "true".into(), *prim))
            }
            Pred::Result => {
                let (name, prim) = result.expect("validated result in ensures");
                Ok((name.to_owned(), "true".into(), prim))
            }
            Pred::Int { ty, value } => {
                let n: i128 = value.parse().expect("validated integer literal");
                Ok((bv_literal(*ty, n), "true".into(), *ty))
            }
            Pred::Bool(b) => Ok((
                if *b { "true" } else { "false" }.into(),
                "true".into(),
                Primitive::Bool,
            )),
            Pred::Unit => Ok(("true".into(), "true".into(), Primitive::Unit)),
            Pred::Not(inner) => {
                let (v, s, _) = self.encode_pred_typed(inner, params, result)?;
                let val = self.define_val("not", "Bool", &format!("(not {v})"))?;
                Ok((val, s, Primitive::Bool))
            }
            Pred::Implies { left, right } => {
                let (lv, ls, _) = self.encode_pred_typed(left, params, result)?;
                let (rv, rs, _) = self.encode_pred_typed(right, params, result)?;
                let val = self.define_val("imp", "Bool", &format!("(=> {lv} {rv})"))?;
                let safe =
                    self.define_val("imp_safe", "Bool", &format!("(and {ls} (=> {lv} {rs}))"))?;
                Ok((val, safe, Primitive::Bool))
            }
            Pred::Binary { op, left, right } => {
                let (lv, ls, lprim) = self.encode_pred_typed(left, params, result)?;
                let (rv, rs, _) = self.encode_pred_typed(right, params, result)?;
                self.encode_binary(*op, lprim, &lv, &ls, &rv, &rs)
            }
            Pred::Widen { ty, value } => {
                let (v, s, src_prim) = self.encode_pred_typed(value, params, result)?;
                self.encode_conversion(true, src_prim, *ty, &v, &s)
            }
        }
    }

    fn encode_expr(
        &mut self,
        expr: &Expr,
        locals: &BTreeMap<&str, (String, Primitive)>,
    ) -> Result<(String, String, Primitive), Diagnostic> {
        match expr {
            Expr::Read(id) => {
                let (name, prim) = &locals[id.as_str()];
                Ok((name.clone(), "true".into(), *prim))
            }
            Expr::Int { ty, value } => {
                let n: i128 = value.parse().expect("validated integer literal");
                Ok((bv_literal(*ty, n), "true".into(), *ty))
            }
            Expr::Bool(b) => Ok((
                if *b { "true" } else { "false" }.into(),
                "true".into(),
                Primitive::Bool,
            )),
            Expr::Unit => Ok(("true".into(), "true".into(), Primitive::Unit)),
            Expr::Binary { op, left, right } => {
                let (lv, ls, lprim) = self.encode_expr(left, locals)?;
                let (rv, rs, _) = self.encode_expr(right, locals)?;
                self.encode_binary(*op, lprim, &lv, &ls, &rv, &rs)
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let (cv, cs, _) = self.encode_expr(condition, locals)?;
                let (tv, ts, prim) = self.encode_expr(then_branch, locals)?;
                let (ev, es, _) = self.encode_expr(else_branch, locals)?;
                let val =
                    self.define_val("ite", &smt_sort(prim), &format!("(ite {cv} {tv} {ev})"))?;
                let safe = self.define_val(
                    "ite_safe",
                    "Bool",
                    &format!("(and {cs} (ite {cv} {ts} {es}))"),
                )?;
                Ok((val, safe, prim))
            }
            Expr::Widen { ty, value } | Expr::Convert { ty, value } => {
                let widen = matches!(expr, Expr::Widen { .. });
                let (v, s, src_prim) = self.encode_expr(value, locals)?;
                self.encode_conversion(widen, src_prim, *ty, &v, &s)
            }
            Expr::Call {
                function: callee_id,
                args,
            } => {
                let callee = find_function(self.snapshot, callee_id)?;
                let mut callee_env = BTreeMap::new();
                let mut safe_guards = Vec::new();
                for (param, arg) in callee.params.iter().zip(args) {
                    let (av, asafe, aprim) = self.encode_expr(arg, locals)?;
                    safe_guards.push(asafe);
                    if let Some(bounds) = encode_bounds_cond(self.snapshot, &param.ty, aprim, &av) {
                        safe_guards.push(bounds);
                    }
                    callee_env.insert(param.id.as_str(), (av, aprim));
                }
                for req in &callee.requires {
                    let (rv, rs) = self.encode_pred(req, &callee_env, None)?;
                    safe_guards.push(rs);
                    safe_guards.push(rv);
                }
                let (res_val, body_safe, res_prim) =
                    self.encode_function_body(callee, &callee_env)?;
                safe_guards.push(body_safe);
                let all_safe = self.define_val("call_safe", "Bool", &conjoin_smt(&safe_guards))?;
                Ok((res_val, all_safe, res_prim))
            }
            Expr::ArrayLit { .. }
            | Expr::Index { .. }
            | Expr::RecordLit { .. }
            | Expr::Field { .. }
            | Expr::Variant { .. }
            | Expr::Match { .. } => Err(Diagnostic::new(
                "unsupported",
                "/function",
                "SMT-LIB 2 encoding is not yet supported for schema 4 L1 expressions",
                None,
            )),
        }
    }

    fn encode_binary(
        &mut self,
        op: Op,
        ty: Primitive,
        lv: &str,
        ls: &str,
        rv: &str,
        rs: &str,
    ) -> Result<(String, String, Primitive), Diagnostic> {
        match op {
            Op::And => {
                let val = self.define_val("and", "Bool", &format!("(and {lv} {rv})"))?;
                let safe =
                    self.define_val("and_safe", "Bool", &format!("(and {ls} (=> {lv} {rs}))"))?;
                Ok((val, safe, Primitive::Bool))
            }
            Op::Or => {
                let val = self.define_val("or", "Bool", &format!("(or {lv} {rv})"))?;
                let safe = self.define_val(
                    "or_safe",
                    "Bool",
                    &format!("(and {ls} (=> (not {lv}) {rs}))"),
                )?;
                Ok((val, safe, Primitive::Bool))
            }
            Op::Eq => {
                let eq_expr = if ty == Primitive::Unit {
                    "true".to_owned()
                } else {
                    format!("(= {lv} {rv})")
                };
                let val = self.define_val("eq", "Bool", &eq_expr)?;
                let safe = self.define_val("eq_safe", "Bool", &format!("(and {ls} {rs})"))?;
                Ok((val, safe, Primitive::Bool))
            }
            Op::Lt => {
                let cmp = if is_signed(ty) { "bvslt" } else { "bvult" };
                let val = self.define_val("lt", "Bool", &format!("({cmp} {lv} {rv})"))?;
                let safe = self.define_val("lt_safe", "Bool", &format!("(and {ls} {rs})"))?;
                Ok((val, safe, Primitive::Bool))
            }
            Op::Add | Op::Sub | Op::Mul => {
                let w = bit_width(ty).expect("integer width");
                let signed = is_signed(ty);
                let ext_w = w * 2;
                let ext_op = if signed { "sign_extend" } else { "zero_extend" };
                let bv_op = match op {
                    Op::Add => "bvadd",
                    Op::Sub => "bvsub",
                    Op::Mul => "bvmul",
                    _ => unreachable!(),
                };
                let ea = format!("((_ {ext_op} {w}) {lv})");
                let eb = format!("((_ {ext_op} {w}) {rv})");
                let ext_res = self.define_val(
                    "ext",
                    &format!("(_ BitVec {ext_w})"),
                    &format!("({bv_op} {ea} {eb})"),
                )?;
                let val = self.define_val(
                    "arith",
                    &format!("(_ BitVec {w})"),
                    &format!("((_ extract {} 0) {ext_res})", w - 1),
                )?;
                let in_range = if signed {
                    format!("(= {ext_res} ((_ sign_extend {w}) {val}))")
                } else {
                    format!("(= ((_ extract {} {w}) {ext_res}) (_ bv0 {w}))", ext_w - 1)
                };
                let safe =
                    self.define_val("arith_safe", "Bool", &format!("(and {ls} {rs} {in_range})"))?;
                Ok((val, safe, ty))
            }
            Op::Div => {
                let w = bit_width(ty).expect("integer width");
                let signed = is_signed(ty);
                let div_op = if signed { "bvsdiv" } else { "bvudiv" };
                let val = self.define_val(
                    "div",
                    &format!("(_ BitVec {w})"),
                    &format!("({div_op} {lv} {rv})"),
                )?;
                let nonzero = format!("(not (= {rv} (_ bv0 {w})))");
                let div_safe = if signed {
                    let min_lit = bv_literal(ty, ty.integer_bounds().expect("signed bounds").0);
                    let neg1_lit = bv_literal(ty, -1);
                    format!("(and {nonzero} (not (and (= {lv} {min_lit}) (= {rv} {neg1_lit}))))")
                } else {
                    nonzero
                };
                let safe =
                    self.define_val("div_safe", "Bool", &format!("(and {ls} {rs} {div_safe})"))?;
                Ok((val, safe, ty))
            }
        }
    }

    fn encode_conversion(
        &mut self,
        widen: bool,
        src: Primitive,
        dst: Primitive,
        val: &str,
        val_safe: &str,
    ) -> Result<(String, String, Primitive), Diagnostic> {
        let src_w = bit_width(src).expect("integer source");
        let dst_w = bit_width(dst).expect("integer target");
        let src_signed = is_signed(src);
        let converted = match dst_w.cmp(&src_w) {
            std::cmp::Ordering::Equal => val.to_owned(),
            std::cmp::Ordering::Less => self.define_val(
                "trunc",
                &format!("(_ BitVec {dst_w})"),
                &format!("((_ extract {} 0) {val})", dst_w - 1),
            )?,
            std::cmp::Ordering::Greater => {
                let ext_op = if src_signed {
                    "sign_extend"
                } else {
                    "zero_extend"
                };
                self.define_val(
                    "widen",
                    &format!("(_ BitVec {dst_w})"),
                    &format!("((_ {ext_op} {}) {val})", dst_w - src_w),
                )?
            }
        };
        if widen {
            Ok((converted, val_safe.to_owned(), dst))
        } else {
            let ext_op = if src_signed {
                "sign_extend"
            } else {
                "zero_extend"
            };
            let ext128 = format!("((_ {ext_op} {}) {val})", 128 - src_w);
            let (t_min, t_max) = dst.integer_bounds().expect("integer target bounds");
            let min128 = bv_literal_128(t_min);
            let max128 = bv_literal_128(t_max);
            let safe = self.define_val(
                "conv_safe",
                "Bool",
                &format!("(and {val_safe} (bvsle {min128} {ext128}) (bvsle {ext128} {max128}))"),
            )?;
            Ok((converted, safe, dst))
        }
    }
}

fn conjoin_smt(clauses: &[String]) -> String {
    if clauses.is_empty() {
        "true".into()
    } else if clauses.len() == 1 {
        clauses[0].clone()
    } else {
        format!("(and {})", clauses.join(" "))
    }
}

pub(crate) fn resolve_primitive(snapshot: &Snapshot, ty: &TypeRef) -> Primitive {
    match ty {
        TypeRef::Primitive(p) => *p,
        TypeRef::Named(id) => {
            let types = &snapshot.program().types;
            let index = types
                .binary_search_by(|t| t.id.as_str().cmp(id))
                .expect("validated type");
            types[index].repr
        }
    }
}

fn encode_bounds_cond(
    snapshot: &Snapshot,
    ty: &TypeRef,
    prim: Primitive,
    var: &str,
) -> Option<String> {
    let TypeRef::Named(id) = ty else {
        return None;
    };
    let types = &snapshot.program().types;
    let index = types
        .binary_search_by(|t| t.id.as_str().cmp(id))
        .expect("validated type");
    let bounds = types[index].bounds.as_ref()?;
    let min: i128 = bounds.min.parse().expect("validated min");
    let max: i128 = bounds.max.parse().expect("validated max");
    let le = if is_signed(prim) { "bvsle" } else { "bvule" };
    Some(format!(
        "(and ({le} {} {var}) ({le} {var} {}))",
        bv_literal(prim, min),
        bv_literal(prim, max)
    ))
}

fn smt_sort(prim: Primitive) -> String {
    match bit_width(prim) {
        Some(w) => format!("(_ BitVec {w})"),
        None => "Bool".into(),
    }
}

fn bit_width(prim: Primitive) -> Option<usize> {
    Some(match prim {
        Primitive::U8 | Primitive::I8 => 8,
        Primitive::U16 | Primitive::I16 => 16,
        Primitive::U32 | Primitive::I32 => 32,
        Primitive::U64 | Primitive::I64 => 64,
        Primitive::Bool | Primitive::Unit => return None,
    })
}

fn is_signed(prim: Primitive) -> bool {
    matches!(
        prim,
        Primitive::I8 | Primitive::I16 | Primitive::I32 | Primitive::I64
    )
}

fn bv_literal(prim: Primitive, value: i128) -> String {
    let w = bit_width(prim).expect("integer width");
    let mask = if w == 64 {
        u64::MAX as u128
    } else {
        (1u128 << w) - 1
    };
    let raw = (value as u128) & mask;
    format!("(_ bv{raw} {w})")
}

fn bv_literal_128(value: i128) -> String {
    let raw = value as u128;
    let hi = (raw >> 64) as u64;
    let lo = raw as u64;
    let mut hex = String::with_capacity(34);
    hex.push_str("#x");
    write!(&mut hex, "{hi:016x}{lo:016x}").expect("string write cannot fail");
    hex
}

// --- S-expression parser for `(get-value ...)` responses ---

#[derive(Debug, PartialEq, Eq)]
enum Sexp {
    Atom(String),
    List(Vec<Sexp>),
}

fn parse_sexps(input: &str) -> Option<Vec<Sexp>> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b';' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'(' => {
                tokens.push("(");
                i += 1;
            }
            b')' => {
                tokens.push(")");
                i += 1;
            }
            b'|' => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'|' {
                    i += 1;
                }
                if i >= bytes.len() {
                    return None;
                }
                i += 1;
                tokens.push(&input[start..i]);
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b'(' | b')' | b';')
                {
                    i += 1;
                }
                tokens.push(&input[start..i]);
            }
        }
    }

    let mut stack: Vec<Vec<Sexp>> = vec![Vec::new()];
    for tok in tokens {
        match tok {
            "(" => {
                if stack.len() >= MAX_SEXP_DEPTH {
                    return None;
                }
                stack.push(Vec::new());
            }
            ")" => {
                if stack.len() <= 1 {
                    return None;
                }
                let list = stack.pop().expect("non-empty stack");
                stack
                    .last_mut()
                    .expect("outer frame")
                    .push(Sexp::List(list));
            }
            atom => stack
                .last_mut()
                .expect("outer frame")
                .push(Sexp::Atom(atom.to_owned())),
        }
    }
    if stack.len() != 1 {
        return None;
    }
    Some(stack.pop().expect("root frame"))
}

fn parse_get_value(snapshot: &Snapshot, function: &Function, text: &str) -> Option<Vec<Value>> {
    let sexps = parse_sexps(text)?;
    let list = sexps.into_iter().find_map(|s| match s {
        Sexp::List(items) => Some(items),
        Sexp::Atom(_) => None,
    })?;

    let mut assignments = BTreeMap::new();
    for item in list {
        let Sexp::List(mut pair) = item else {
            return None;
        };
        if pair.len() != 2 {
            return None;
        }
        let val_sexp = pair.pop()?;
        let Sexp::Atom(name) = pair.pop()? else {
            return None;
        };
        let name = name
            .strip_prefix('|')
            .and_then(|s| s.strip_suffix('|'))
            .unwrap_or(&name)
            .to_owned();
        assignments.insert(name, val_sexp);
    }

    let mut values = Vec::with_capacity(function.params.len());
    for (idx, param) in function.params.iter().enumerate() {
        let prim = resolve_primitive(snapshot, &param.ty);
        if prim == Primitive::Unit {
            values.push(Value::Unit);
            continue;
        }
        let key = format!("p_{idx}");
        let sexp = assignments.get(&key)?;
        values.push(sexp_to_value(prim, sexp)?);
    }
    Some(values)
}

fn sexp_to_value(prim: Primitive, sexp: &Sexp) -> Option<Value> {
    if prim == Primitive::Bool {
        return match sexp {
            Sexp::Atom(a) if a == "true" => Some(Value::Bool(true)),
            Sexp::Atom(a) if a == "false" => Some(Value::Bool(false)),
            _ => None,
        };
    }
    if prim == Primitive::Unit {
        return Some(Value::Unit);
    }
    let width = bit_width(prim)?;
    let bits = parse_bv_bits(sexp, width)?;
    bits_to_value(prim, bits)
}

fn parse_bv_bits(sexp: &Sexp, expected_width: usize) -> Option<u128> {
    match sexp {
        Sexp::Atom(atom) => {
            if let Some(hex) = atom.strip_prefix("#x") {
                if hex.is_empty() || hex.len() * 4 != expected_width {
                    return None;
                }
                u128::from_str_radix(hex, 16).ok()
            } else if let Some(bin) = atom.strip_prefix("#b") {
                if bin.is_empty() || bin.len() != expected_width {
                    return None;
                }
                u128::from_str_radix(bin, 2).ok()
            } else {
                None
            }
        }
        Sexp::List(items) => match items.as_slice() {
            [Sexp::Atom(us), Sexp::Atom(bv), Sexp::Atom(w)] if us == "_" => {
                let val_str = bv.strip_prefix("bv")?;
                let parsed_w: usize = w.parse().ok()?;
                if parsed_w != expected_width {
                    return None;
                }
                val_str.parse::<u128>().ok()
            }
            [Sexp::Atom(op), inner] if op == "bvneg" => {
                let v = parse_bv_bits(inner, expected_width)?;
                let mask = if expected_width == 64 {
                    u64::MAX as u128
                } else {
                    (1u128 << expected_width) - 1
                };
                Some(((!v).wrapping_add(1)) & mask)
            }
            _ => None,
        },
    }
}

fn bits_to_value(prim: Primitive, bits: u128) -> Option<Value> {
    let width = bit_width(prim)?;
    let mask = if width == 64 {
        u64::MAX as u128
    } else {
        (1u128 << width) - 1
    };
    let masked = bits & mask;
    let signed = is_signed(prim);
    let value = if signed {
        let sign_bit = 1u128 << (width - 1);
        if masked & sign_bit != 0 {
            (masked as i128) - ((1u128 << width) as i128)
        } else {
            masked as i128
        }
    } else {
        masked as i128
    };
    Some(Value::Int { ty: prim, value })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;

    #[test]
    fn emit_smt2_contains_logic_bounds_and_checked_ops() {
        let snapshot = import_source(
            "module metrology;
type Adc12 = u16 where 0 <= value <= 4095;
fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}",
            None,
        )
        .unwrap();
        let fn_id = snapshot.resolve("metrology", "adc_to_mv").unwrap();
        let smt2 = emit_smt2(&snapshot, fn_id, &format!("{fn_id}:ensures:0")).unwrap();
        assert!(smt2.contains("(set-logic QF_BV)"));
        assert!(smt2.contains("(declare-const p_0 (_ BitVec 16))"));
        assert!(smt2.contains("(bvule (_ bv0 16) p_0)"));
        assert!(smt2.contains("(bvule p_0 (_ bv4095 16))"));
        assert!(smt2.contains("bvmul"));
        assert!(smt2.contains("bvudiv"));
        assert!(smt2.contains("(check-sat)"));
        assert!(smt2.contains("(get-value (p_0))"));
    }

    #[test]
    fn parse_get_value_handles_hex_binary_and_indexed_bv() {
        let snapshot = import_source(
            "module m; fn f(a: u16, b: i8, c: bool, d: u64) -> u32 { return 0u32; }",
            None,
        )
        .unwrap();
        let fn_id = snapshot.resolve("m", "f").unwrap();
        let function = find_function(&snapshot, fn_id).unwrap();
        let response =
            "((p_0 #x0fff) (p_1 #b11111111) (p_2 true) (p_3 (_ bv18446744073709551615 64)))";
        let args = parse_get_value(&snapshot, function, response).unwrap();
        assert_eq!(
            args,
            vec![
                Value::Int {
                    ty: Primitive::U16,
                    value: 4095
                },
                Value::Int {
                    ty: Primitive::I8,
                    value: -1
                },
                Value::Bool(true),
                Value::Int {
                    ty: Primitive::U64,
                    value: i128::from(u64::MAX)
                },
            ]
        );
    }

    #[test]
    fn bv_literal_128_formats_negative_and_u64_max() {
        assert_eq!(bv_literal_128(0), "#x00000000000000000000000000000000");
        assert_eq!(bv_literal_128(-1), "#xffffffffffffffffffffffffffffffff");
        assert_eq!(
            bv_literal_128(i128::from(u64::MAX)),
            "#x0000000000000000ffffffffffffffff"
        );
    }

    #[cfg(unix)]
    #[test]
    fn smtlib_subprocess_adapter_covers_unsat_sat_replay_unknown_timeout_and_missing() {
        use crate::{verify_function, SolverOption, VerifyOptions};
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let snapshot = import_source(
            "module m;
fn div_bad(x: u8, y: u8) -> u8
    ensures result <= x
{
    return x / y;
}",
            None,
        )
        .unwrap();
        let fn_id = snapshot.resolve("m", "div_bad").unwrap();

        let dir = std::env::temp_dir().join(format!("verent_smt_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let make_script = |name: &str, body: &str| {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\ncat >/dev/null\n{body}\n")).unwrap();
            let mut perms = fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).unwrap();
            path
        };

        // 1. unsat -> Verified (except PreconditionSat -> Disproved)
        let unsat = make_script("unsat.sh", "echo unsat");
        let rep = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                timeout_ms: 2_000,
                max_exact_domain: 0,
                solver: SolverOption::SmtLib(unsat),
            },
        )
        .unwrap();
        let safety = rep
            .obligations
            .iter()
            .find(|o| o.kind == ObligationKind::Safety)
            .unwrap();
        assert_eq!(safety.status, Status::Verified);
        assert_eq!(safety.verifier, "smtlib:unsat.sh");

        // 2. sat with real counterexample (y = 0) -> Disproved & replayed
        let sat_real = make_script("sat_real.sh", "echo sat\necho '((p_0 #x01) (p_1 #x00))'");
        let rep = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                timeout_ms: 2_000,
                max_exact_domain: 0,
                solver: SolverOption::SmtLib(sat_real),
            },
        )
        .unwrap();
        let safety = rep
            .obligations
            .iter()
            .find(|o| o.kind == ObligationKind::Safety)
            .unwrap();
        assert_eq!(safety.status, Status::Disproved);
        assert!(safety.counterexample.as_ref().unwrap().replayed);

        // 3. sat with bogus counterexample (y = 1, safe!) -> downgraded to Unknown
        let sat_bogus = make_script("sat_bogus.sh", "echo sat\necho '((p_0 #x01) (p_1 #x01))'");
        let rep = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                timeout_ms: 2_000,
                max_exact_domain: 0,
                solver: SolverOption::SmtLib(sat_bogus),
            },
        )
        .unwrap();
        let safety = rep
            .obligations
            .iter()
            .find(|o| o.kind == ObligationKind::Safety)
            .unwrap();
        assert_eq!(safety.status, Status::Unknown);
        assert!(safety.counterexample.is_none());

        // 4. unknown -> Unknown
        let unk = make_script("unknown.sh", "echo unknown");
        let rep = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                timeout_ms: 2_000,
                max_exact_domain: 0,
                solver: SolverOption::SmtLib(unk),
            },
        )
        .unwrap();
        assert_eq!(
            rep.obligations
                .iter()
                .find(|o| o.kind == ObligationKind::Safety)
                .unwrap()
                .status,
            Status::Unknown
        );

        // 5. timeout -> Unknown
        let slow = make_script("slow.sh", "sleep 2\necho unsat");
        let rep = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                timeout_ms: 50,
                max_exact_domain: 0,
                solver: SolverOption::SmtLib(slow),
            },
        )
        .unwrap();
        assert_eq!(
            rep.obligations
                .iter()
                .find(|o| o.kind == ObligationKind::Safety)
                .unwrap()
                .status,
            Status::Unknown
        );

        // 6. missing binary -> Unknown
        let rep = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                timeout_ms: 500,
                max_exact_domain: 0,
                solver: SolverOption::SmtLib(dir.join("does_not_exist")),
            },
        )
        .unwrap();
        assert_eq!(
            rep.obligations
                .iter()
                .find(|o| o.kind == ObligationKind::Safety)
                .unwrap()
                .status,
            Status::Unknown
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
