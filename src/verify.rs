//! Pure-Rust exact and interval verifier, evidence checking, and counterexample replay.

use crate::evaluator::{execute, fits, Fault, Value, MAX_STEPS};
use crate::model::*;
use crate::smt::{find_function, solve_with_smtlib, status_from_smt_outcome};
use crate::snapshot::Snapshot;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const EXACT_VERIFIER: &str = "verent-exact:1";
const MAX_ABS_CALL_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    Verified,
    Disproved,
    Unknown,
    NotRun,
    Stale,
    Assumed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ObligationKind {
    PredicateSafety,
    PreconditionSat,
    Safety,
    Postcondition,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counterexample {
    pub function: String,
    pub args: Vec<Value>,
    pub observed: Option<Value>,
    pub fault: Option<Fault>,
    pub expected: String,
    pub replayed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub schema: u32,
    pub id: String,
    pub kind: ObligationKind,
    pub function: String,
    pub index: Option<usize>,
    pub status: Status,
    pub vacuous: bool,
    pub snapshot_hash: String,
    pub entity_revision: String,
    pub formula_hash: String,
    pub verifier: String,
    pub assumptions: Vec<String>,
    pub counterexample: Option<Counterexample>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyReport {
    pub schema: u32,
    pub snapshot_hash: String,
    pub function: String,
    pub obligations: Vec<Evidence>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SolverOption {
    Auto,
    BuiltInOnly,
    SmtLib(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyOptions {
    pub timeout_ms: u64,
    pub max_exact_domain: u64,
    pub solver: SolverOption,
}

impl Default for VerifyOptions {
    fn default() -> Self {
        Self {
            timeout_ms: 5_000,
            max_exact_domain: 65_536,
            solver: SolverOption::Auto,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ObligationSpec {
    pub id: String,
    pub kind: ObligationKind,
    pub index: Option<usize>,
}

pub(crate) fn obligations_for_function(function: &Function) -> Vec<ObligationSpec> {
    let fn_id = &function.id;
    let mut specs = Vec::new();
    for i in 0..function.requires.len() {
        specs.push(ObligationSpec {
            id: format!("{fn_id}:requires:{i}:safety"),
            kind: ObligationKind::PredicateSafety,
            index: Some(i),
        });
    }
    specs.push(ObligationSpec {
        id: format!("{fn_id}:precondition_sat"),
        kind: ObligationKind::PreconditionSat,
        index: None,
    });
    specs.push(ObligationSpec {
        id: format!("{fn_id}:safety"),
        kind: ObligationKind::Safety,
        index: None,
    });
    for i in 0..function.ensures.len() {
        specs.push(ObligationSpec {
            id: format!("{fn_id}:ensures:{i}:safety"),
            kind: ObligationKind::PredicateSafety,
            index: Some(i),
        });
    }
    for i in 0..function.ensures.len() {
        specs.push(ObligationSpec {
            id: format!("{fn_id}:ensures:{i}"),
            kind: ObligationKind::Postcondition,
            index: Some(i),
        });
    }
    specs
}

fn compute_formula_hash(snapshot: &Snapshot, function: &Function, spec: &ObligationSpec) -> String {
    #[derive(Serialize)]
    struct ObligationFormula<'a> {
        id: &'a str,
        kind: ObligationKind,
        function: &'a str,
        index: Option<usize>,
        snapshot_hash: &'a str,
        entity_revision: &'a str,
    }
    let payload = ObligationFormula {
        id: &spec.id,
        kind: spec.kind,
        function: &function.id,
        index: spec.index,
        snapshot_hash: snapshot.hash(),
        entity_revision: snapshot.revision(&function.id).unwrap_or(""),
    };
    let bytes = serde_json::to_vec(&payload).expect("serializable obligation formula");
    let mut hash = Sha256::new();
    hash.update(b"verent:obligation:1\0");
    hash.update(&bytes);
    format!("{:x}", hash.finalize())
}

pub fn check_evidence(snapshot: &Snapshot, evidence: &Evidence) -> Status {
    if evidence.schema != 1 {
        return Status::Stale;
    }
    if evidence.snapshot_hash != snapshot.hash() {
        return Status::Stale;
    }
    if snapshot.revision(&evidence.function) != Some(evidence.entity_revision.as_str()) {
        return Status::Stale;
    }
    let Ok(function) = find_function(snapshot, &evidence.function) else {
        return Status::Stale;
    };
    let specs = obligations_for_function(function);
    let Some(spec) = specs.into_iter().find(|s| s.id == evidence.id) else {
        return Status::Stale;
    };
    if spec.kind != evidence.kind || spec.index != evidence.index {
        return Status::Stale;
    }
    if evidence.formula_hash != compute_formula_hash(snapshot, function, &spec) {
        return Status::Stale;
    }
    evidence.status
}

pub fn replay_counterexample(
    snapshot: &Snapshot,
    counterexample: &Counterexample,
) -> Result<bool, Diagnostic> {
    let function = find_function(snapshot, &counterexample.function)?;
    if counterexample.args.len() != function.params.len() {
        return Ok(false);
    }
    for (param, val) in function.params.iter().zip(&counterexample.args) {
        if !value_satisfies_type(snapshot, &param.ty, val) {
            return Ok(false);
        }
    }
    let env: Vec<(&str, Value)> = function
        .params
        .iter()
        .zip(&counterexample.args)
        .map(|(p, v)| (p.id.as_str(), v.clone()))
        .collect();

    if let Some(expected_fault) = &counterexample.fault {
        for req in &function.requires {
            if eval_pred(req, &env, None) != Ok(Value::Bool(true)) {
                return Ok(false);
            }
        }
        return match execute(snapshot, &function.id, &counterexample.args, MAX_STEPS) {
            Err(actual) => Ok(
                actual.code == expected_fault.code && actual.function == expected_fault.function
            ),
            Ok(_) => Ok(false),
        };
    }

    if let Some(expected_val) = &counterexample.observed {
        for req in &function.requires {
            if eval_pred(req, &env, None) != Ok(Value::Bool(true)) {
                return Ok(false);
            }
        }
        let Ok(exec) = execute(snapshot, &function.id, &counterexample.args, MAX_STEPS) else {
            return Ok(false);
        };
        if &exec.value != expected_val {
            return Ok(false);
        }
        for ens in &function.ensures {
            if matches!(
                eval_pred(ens, &env, Some(exec.value.clone())),
                Ok(Value::Bool(false))
            ) {
                return Ok(true);
            }
        }
        return Ok(false);
    }

    // PredicateSafety counterexample (`fault: None`, `observed: None`).
    for req in &function.requires {
        match eval_pred(req, &env, None) {
            Ok(Value::Bool(true)) => {}
            Ok(Value::Bool(false)) => return Ok(false),
            Err(_) => return Ok(true),
            _ => unreachable!("validated boolean predicate"),
        }
    }
    let Ok(exec) = execute(snapshot, &function.id, &counterexample.args, MAX_STEPS) else {
        return Ok(false);
    };
    for ens in &function.ensures {
        if eval_pred(ens, &env, Some(exec.value.clone())).is_err() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn function_uses_l1(snapshot: &Snapshot, function: &Function) -> bool {
    if function.schema == 4 {
        return true;
    }
    let mut visited = std::collections::BTreeSet::new();
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(function.id.clone());
    while let Some(id) = queue.pop_front() {
        if !visited.insert(id.clone()) {
            continue;
        }
        if let Ok(func) = find_function(snapshot, &id) {
            if func.schema == 4 {
                return true;
            }
        }
        for edge in snapshot.dependencies(&id) {
            if edge.kind == EdgeKind::Call && !visited.contains(&edge.target) {
                queue.push_back(edge.target);
            }
        }
    }
    false
}

pub fn verify_function(
    snapshot: &Snapshot,
    function_id: &str,
    options: &VerifyOptions,
) -> Result<VerifyReport, Diagnostic> {
    let function = find_function(snapshot, function_id)?;
    let specs = obligations_for_function(function);
    let entity_revision = snapshot
        .revision(&function.id)
        .expect("validated function revision")
        .to_owned();
    let assumptions = collect_assumptions(snapshot, function);

    let mut results = if function_uses_l1(snapshot, function) {
        specs
            .iter()
            .map(|_| ObligationResult {
                status: Status::Unknown,
                vacuous: false,
                verifier: "verent-exact:1".into(),
                counterexample: None,
                detail: "L1 composite types and bounded loops are not yet formally proved by verent-exact:1".into(),
            })
            .collect()
    } else {
        match &options.solver {
            SolverOption::BuiltInOnly => verify_builtin(snapshot, function, &specs, options),
            SolverOption::SmtLib(path) => {
                verify_with_solver(snapshot, function, &specs, path, options)
            }
            SolverOption::Auto => {
                let mut results = verify_builtin(snapshot, function, &specs, options);
                if results.iter().any(|r| r.status == Status::Unknown) {
                    if let Some(z3_path) = find_z3_in_path() {
                        let smt_results =
                            verify_with_solver(snapshot, function, &specs, &z3_path, options);
                        for (builtin, smt) in results.iter_mut().zip(smt_results) {
                            if builtin.status == Status::Unknown && smt.status != Status::Unknown {
                                *builtin = smt;
                            }
                        }
                    }
                }
                results
            }
        }
    };

    let pre_sat_disproved = results
        .iter()
        .zip(&specs)
        .any(|(r, s)| s.kind == ObligationKind::PreconditionSat && r.status == Status::Disproved);
    if pre_sat_disproved {
        for (res, spec) in results.iter_mut().zip(&specs) {
            if matches!(
                spec.kind,
                ObligationKind::Safety | ObligationKind::Postcondition
            ) || (spec.kind == ObligationKind::PredicateSafety && spec.id.contains(":ensures:"))
            {
                res.vacuous = true;
            }
        }
    }

    let obligations = specs
        .into_iter()
        .zip(results)
        .map(|(spec, res)| Evidence {
            schema: 1,
            formula_hash: compute_formula_hash(snapshot, function, &spec),
            id: spec.id,
            kind: spec.kind,
            function: function.id.clone(),
            index: spec.index,
            status: res.status,
            vacuous: res.vacuous,
            snapshot_hash: snapshot.hash().to_owned(),
            entity_revision: entity_revision.clone(),
            verifier: res.verifier,
            assumptions: assumptions.clone(),
            counterexample: res.counterexample,
            detail: res.detail,
        })
        .collect();

    Ok(VerifyReport {
        schema: 1,
        snapshot_hash: snapshot.hash().to_owned(),
        function: function.id.clone(),
        obligations,
    })
}

struct ObligationResult {
    status: Status,
    vacuous: bool,
    verifier: String,
    counterexample: Option<Counterexample>,
    detail: String,
}

fn collect_assumptions(snapshot: &Snapshot, function: &Function) -> Vec<String> {
    let mut out = Vec::new();
    for param in &function.params {
        if let TypeRef::Named(tid) = &param.ty {
            let types = &snapshot.program().types;
            let idx = types
                .binary_search_by(|t| t.id.as_str().cmp(tid))
                .expect("validated type");
            if let Some(bounds) = &types[idx].bounds {
                out.push(format!(
                    "param {}: {} in [{}..={}]",
                    param.name, types[idx].name, bounds.min, bounds.max
                ));
            }
        }
    }
    for req in &function.requires {
        out.push(format!("requires: {req:?}"));
    }
    out
}

fn find_z3_in_path() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("z3");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn verify_with_solver(
    snapshot: &Snapshot,
    function: &Function,
    specs: &[ObligationSpec],
    solver_path: &Path,
    options: &VerifyOptions,
) -> Vec<ObligationResult> {
    specs
        .iter()
        .map(|spec| {
            let outcome =
                solve_with_smtlib(snapshot, function, spec, solver_path, options.timeout_ms);
            let (status, counterexample, verifier, detail) =
                status_from_smt_outcome(spec.kind, outcome, |args| {
                    replay_smt_counterexample(snapshot, function, spec, args)
                });
            ObligationResult {
                status,
                vacuous: false,
                verifier,
                counterexample,
                detail,
            }
        })
        .collect()
}

fn replay_smt_counterexample(
    snapshot: &Snapshot,
    function: &Function,
    spec: &ObligationSpec,
    args: &[Value],
) -> Option<(Status, Option<Counterexample>, String)> {
    if args.len() != function.params.len() {
        return None;
    }
    let env: Vec<(&str, Value)> = function
        .params
        .iter()
        .zip(args)
        .map(|(p, v)| (p.id.as_str(), v.clone()))
        .collect();

    // Ensure parameter refinements are satisfied.
    for (param, val) in function.params.iter().zip(args) {
        if !value_satisfies_type(snapshot, &param.ty, val) {
            return None;
        }
    }

    match spec.kind {
        ObligationKind::PreconditionSat => None,
        ObligationKind::PredicateSafety => {
            let idx = spec.index?;
            if spec.id.contains(":requires:") {
                for req in function.requires.iter().take(idx) {
                    if eval_pred(req, &env, None) != Ok(Value::Bool(true)) {
                        return None;
                    }
                }
                if eval_pred(&function.requires[idx], &env, None).is_err() {
                    let ce = Counterexample {
                        function: function.id.clone(),
                        args: args.to_vec(),
                        observed: None,
                        fault: None,
                        expected: format!("requires[{idx}] evaluates without fault"),
                        replayed: true,
                    };
                    return Some((
                        Status::Disproved,
                        Some(ce),
                        format!("requires[{idx}] faulted on replayed counterexample"),
                    ));
                }
                None
            } else {
                for req in &function.requires {
                    if eval_pred(req, &env, None) != Ok(Value::Bool(true)) {
                        return None;
                    }
                }
                let Ok(exec) = execute(snapshot, &function.id, args, MAX_STEPS) else {
                    return None;
                };
                if eval_pred(&function.ensures[idx], &env, Some(exec.value.clone())).is_err() {
                    let ce = Counterexample {
                        function: function.id.clone(),
                        args: args.to_vec(),
                        observed: None,
                        fault: None,
                        expected: format!("ensures[{idx}] evaluates without fault"),
                        replayed: true,
                    };
                    return Some((
                        Status::Disproved,
                        Some(ce),
                        format!("ensures[{idx}] faulted on replayed counterexample"),
                    ));
                }
                None
            }
        }
        ObligationKind::Safety => {
            for req in &function.requires {
                if eval_pred(req, &env, None) != Ok(Value::Bool(true)) {
                    return None;
                }
            }
            match execute(snapshot, &function.id, args, MAX_STEPS) {
                Err(fault) => {
                    let ce = Counterexample {
                        function: function.id.clone(),
                        args: args.to_vec(),
                        observed: None,
                        fault: Some(fault.clone()),
                        expected: "safe execution without fault".into(),
                        replayed: true,
                    };
                    Some((
                        Status::Disproved,
                        Some(ce),
                        format!(
                            "execution faulted ({}) on replayed counterexample",
                            fault.code
                        ),
                    ))
                }
                Ok(_) => None,
            }
        }
        ObligationKind::Postcondition => {
            let idx = spec.index?;
            for req in &function.requires {
                if eval_pred(req, &env, None) != Ok(Value::Bool(true)) {
                    return None;
                }
            }
            let Ok(exec) = execute(snapshot, &function.id, args, MAX_STEPS) else {
                return None;
            };
            if eval_pred(&function.ensures[idx], &env, Some(exec.value.clone()))
                == Ok(Value::Bool(false))
            {
                let ce = Counterexample {
                    function: function.id.clone(),
                    args: args.to_vec(),
                    observed: Some(exec.value),
                    fault: None,
                    expected: format!("ensures[{idx}] holds"),
                    replayed: true,
                };
                Some((
                    Status::Disproved,
                    Some(ce),
                    format!("ensures[{idx}] returned false on replayed counterexample"),
                ))
            } else {
                None
            }
        }
    }
}

fn verify_builtin(
    snapshot: &Snapshot,
    function: &Function,
    specs: &[ObligationSpec],
    options: &VerifyOptions,
) -> Vec<ObligationResult> {
    let domain = parameter_domains(snapshot, function);
    let domain_size = domain
        .iter()
        .fold(1u128, |acc, d| acc.saturating_mul(d.size()));
    if domain_size <= u128::from(options.max_exact_domain) {
        verify_exact(snapshot, function, specs, &domain, options.timeout_ms)
    } else {
        verify_intervals(snapshot, function, specs)
    }
}

#[derive(Clone)]
enum ParamDomain {
    Int { ty: Primitive, min: i128, max: i128 },
    Bool,
    Unit,
}

impl ParamDomain {
    fn size(&self) -> u128 {
        match self {
            Self::Int { min, max, .. } => (max - min + 1) as u128,
            Self::Bool => 2,
            Self::Unit => 1,
        }
    }

    fn first(&self) -> Value {
        match self {
            Self::Int { ty, min, .. } => Value::Int {
                ty: *ty,
                value: *min,
            },
            Self::Bool => Value::Bool(false),
            Self::Unit => Value::Unit,
        }
    }

    fn next(&self, current: &Value) -> Option<Value> {
        match (self, current) {
            (Self::Int { ty, max, .. }, Value::Int { value, .. }) => {
                if value < max {
                    Some(Value::Int {
                        ty: *ty,
                        value: value + 1,
                    })
                } else {
                    None
                }
            }
            (Self::Bool, Value::Bool(false)) => Some(Value::Bool(true)),
            _ => None,
        }
    }
}

fn parameter_domains(snapshot: &Snapshot, function: &Function) -> Vec<ParamDomain> {
    function
        .params
        .iter()
        .map(|param| match &param.ty {
            TypeRef::Primitive(p) => match p.integer_bounds() {
                Some((min, max)) => ParamDomain::Int { ty: *p, min, max },
                None if *p == Primitive::Bool => ParamDomain::Bool,
                None => ParamDomain::Unit,
            },
            TypeRef::Named(tid) => {
                let types = &snapshot.program().types;
                let idx = types
                    .binary_search_by(|t| t.id.as_str().cmp(tid))
                    .expect("validated type");
                let td = &types[idx];
                if let Some(bounds) = &td.bounds {
                    ParamDomain::Int {
                        ty: td.repr,
                        min: bounds.min.parse().expect("validated min"),
                        max: bounds.max.parse().expect("validated max"),
                    }
                } else {
                    let (min, max) = td.repr.integer_bounds().expect("integer repr");
                    ParamDomain::Int {
                        ty: td.repr,
                        min,
                        max,
                    }
                }
            }
        })
        .collect()
}

fn verify_exact(
    snapshot: &Snapshot,
    function: &Function,
    specs: &[ObligationSpec],
    domains: &[ParamDomain],
    timeout_ms: u64,
) -> Vec<ObligationResult> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let num_req = function.requires.len();
    let num_ens = function.ensures.len();
    let has_callee_req = function_uses_callee_requires(snapshot, function);

    let mut req_ce: Vec<Option<Counterexample>> = vec![None; num_req];
    let mut found_req_witness = false;
    let mut any_req_fault = false;
    let mut safety_ce: Option<Counterexample> = None;
    let mut safety_unconfirmed_callee_req = false;
    let mut ens_safety_ce: Vec<Option<Counterexample>> = vec![None; num_ens];
    let mut ens_ce: Vec<Option<Counterexample>> = vec![None; num_ens];

    let mut args: Vec<Value> = domains.iter().map(ParamDomain::first).collect();
    let mut iteration = 0u64;
    let mut timed_out = false;

    loop {
        if iteration % 64 == 0 && Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        iteration += 1;

        let env: Vec<(&str, Value)> = function
            .params
            .iter()
            .zip(&args)
            .map(|(p, v)| (p.id.as_str(), v.clone()))
            .collect();

        let mut all_req_true = true;
        for (i, req) in function.requires.iter().enumerate() {
            match eval_pred(req, &env, None) {
                Ok(Value::Bool(true)) => {}
                Ok(Value::Bool(false)) => {
                    all_req_true = false;
                    break;
                }
                Err(msg) => {
                    all_req_true = false;
                    any_req_fault = true;
                    if req_ce[i].is_none() {
                        req_ce[i] = Some(Counterexample {
                            function: function.id.clone(),
                            args: args.clone(),
                            observed: None,
                            fault: None,
                            expected: format!("requires[{i}] evaluates without fault ({msg})"),
                            replayed: true,
                        });
                    }
                    break;
                }
                _ => unreachable!("validated boolean predicate"),
            }
        }

        if all_req_true {
            found_req_witness = true;
            match execute(snapshot, &function.id, &args, MAX_STEPS) {
                Err(fault) => {
                    if safety_ce.is_none() {
                        safety_ce = Some(Counterexample {
                            function: function.id.clone(),
                            args: args.clone(),
                            observed: None,
                            fault: Some(fault),
                            expected: "safe execution without fault".into(),
                            replayed: true,
                        });
                    }
                }
                Ok(exec) => {
                    if has_callee_req
                        && !check_callees_requires_at_runtime(snapshot, function, &args)
                    {
                        safety_unconfirmed_callee_req = true;
                    }
                    for (i, ens) in function.ensures.iter().enumerate() {
                        match eval_pred(ens, &env, Some(exec.value.clone())) {
                            Ok(Value::Bool(true)) => {}
                            Ok(Value::Bool(false)) => {
                                if ens_ce[i].is_none() {
                                    ens_ce[i] = Some(Counterexample {
                                        function: function.id.clone(),
                                        args: args.clone(),
                                        observed: Some(exec.value.clone()),
                                        fault: None,
                                        expected: format!("ensures[{i}] holds"),
                                        replayed: true,
                                    });
                                }
                            }
                            Err(msg) => {
                                if ens_safety_ce[i].is_none() {
                                    ens_safety_ce[i] = Some(Counterexample {
                                        function: function.id.clone(),
                                        args: args.clone(),
                                        observed: None,
                                        fault: None,
                                        expected: format!(
                                            "ensures[{i}] evaluates without fault ({msg})"
                                        ),
                                        replayed: true,
                                    });
                                }
                            }
                            _ => unreachable!("validated boolean predicate"),
                        }
                    }
                }
            }
        }

        if !advance_tuple(domains, &mut args) {
            break;
        }
    }

    let verifier = EXACT_VERIFIER.to_owned();
    specs
        .iter()
        .map(|spec| match spec.kind {
            ObligationKind::PredicateSafety => {
                let idx = spec.index.expect("index");
                if spec.id.contains(":requires:") {
                    if let Some(ce) = &req_ce[idx] {
                        ObligationResult {
                            status: Status::Disproved,
                            vacuous: false,
                            verifier: verifier.clone(),
                            counterexample: Some(ce.clone()),
                            detail: format!("requires[{idx}] faulted on concrete input"),
                        }
                    } else if timed_out {
                        timeout_result(&verifier, timeout_ms)
                    } else {
                        ObligationResult {
                            status: Status::Verified,
                            vacuous: false,
                            verifier: verifier.clone(),
                            counterexample: None,
                            detail: format!("requires[{idx}] verified across full finite domain"),
                        }
                    }
                } else if let Some(ce) = &ens_safety_ce[idx] {
                    ObligationResult {
                        status: Status::Disproved,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: Some(ce.clone()),
                        detail: format!("ensures[{idx}] faulted on concrete input"),
                    }
                } else if timed_out {
                    timeout_result(&verifier, timeout_ms)
                } else {
                    ObligationResult {
                        status: Status::Verified,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: format!("ensures[{idx}] safety verified across full finite domain"),
                    }
                }
            }
            ObligationKind::PreconditionSat => {
                if found_req_witness {
                    ObligationResult {
                        status: Status::Verified,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: "found concrete input satisfying parameter refinements and requires"
                            .into(),
                    }
                } else if timed_out {
                    timeout_result(&verifier, timeout_ms)
                } else if any_req_fault {
                    ObligationResult {
                        status: Status::Unknown,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: "no satisfying input found; requires evaluation faulted on some inputs".into(),
                    }
                } else {
                    ObligationResult {
                        status: Status::Disproved,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: "no input in finite domain satisfies requires (vacuous precondition)"
                            .into(),
                    }
                }
            }
            ObligationKind::Safety => {
                if let Some(ce) = &safety_ce {
                    ObligationResult {
                        status: Status::Disproved,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: Some(ce.clone()),
                        detail: "body execution faulted on concrete input".into(),
                    }
                } else if timed_out {
                    timeout_result(&verifier, timeout_ms)
                } else if safety_unconfirmed_callee_req {
                    ObligationResult {
                        status: Status::Unknown,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: "callee precondition violated during execution; runtime interpreter does not emit callee-precondition fault".into(),
                    }
                } else {
                    ObligationResult {
                        status: Status::Verified,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: "body execution verified safe across full finite domain".into(),
                    }
                }
            }
            ObligationKind::Postcondition => {
                let idx = spec.index.expect("index");
                if let Some(ce) = &ens_ce[idx] {
                    ObligationResult {
                        status: Status::Disproved,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: Some(ce.clone()),
                        detail: format!("ensures[{idx}] falsified on concrete input"),
                    }
                } else if timed_out {
                    timeout_result(&verifier, timeout_ms)
                } else {
                    ObligationResult {
                        status: Status::Verified,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: format!("ensures[{idx}] verified across full finite domain"),
                    }
                }
            }
        })
        .collect()
}

fn timeout_result(verifier: &str, timeout_ms: u64) -> ObligationResult {
    ObligationResult {
        status: Status::Unknown,
        vacuous: false,
        verifier: verifier.to_owned(),
        counterexample: None,
        detail: format!("exact domain enumeration exceeded {timeout_ms} ms deadline"),
    }
}

fn advance_tuple(domains: &[ParamDomain], args: &mut [Value]) -> bool {
    for (domain, val) in domains.iter().zip(args.iter_mut()).rev() {
        if let Some(next) = domain.next(val) {
            *val = next;
            return true;
        }
        *val = domain.first();
    }
    false
}

fn function_uses_callee_requires(snapshot: &Snapshot, function: &Function) -> bool {
    for edge in snapshot.dependencies(&function.id) {
        if edge.kind == EdgeKind::Call {
            if let Ok(callee) = find_function(snapshot, &edge.target) {
                if !callee.requires.is_empty() || function_uses_callee_requires(snapshot, callee) {
                    return true;
                }
            }
        }
    }
    false
}

fn check_callees_requires_at_runtime(
    snapshot: &Snapshot,
    function: &Function,
    args: &[Value],
) -> bool {
    let mut locals = BTreeMap::new();
    for (p, v) in function.params.iter().zip(args) {
        locals.insert(p.id.as_str(), v.clone());
    }
    for req in &function.requires {
        let env: Vec<(&str, Value)> = locals.iter().map(|(&k, v)| (k, v.clone())).collect();
        if eval_pred(req, &env, None) != Ok(Value::Bool(true)) {
            return false;
        }
    }
    for stmt in &function.body {
        match stmt {
            Stmt::Let { binding, value } => {
                let Ok(v) = eval_expr_with_callee_check(snapshot, value, &locals) else {
                    return false;
                };
                locals.insert(binding.id.as_str(), v);
            }
            Stmt::ForRange { .. } => return false,
            Stmt::Return(expr) => {
                return eval_expr_with_callee_check(snapshot, expr, &locals).is_ok();
            }
        }
    }
    true
}

fn eval_expr_with_callee_check(
    snapshot: &Snapshot,
    expr: &Expr,
    locals: &BTreeMap<&str, Value>,
) -> Result<Value, ()> {
    match expr {
        Expr::Read(id) => Ok(locals[id.as_str()].clone()),
        Expr::Int { ty, value } => Ok(Value::Int {
            ty: *ty,
            value: value.parse().expect("validated literal"),
        }),
        Expr::Bool(b) => Ok(Value::Bool(*b)),
        Expr::Unit => Ok(Value::Unit),
        Expr::Binary { op, left, right } => {
            let lv = eval_expr_with_callee_check(snapshot, left, locals)?;
            if *op == Op::And && lv == Value::Bool(false) {
                return Ok(Value::Bool(false));
            }
            if *op == Op::Or && lv == Value::Bool(true) {
                return Ok(Value::Bool(true));
            }
            let rv = eval_expr_with_callee_check(snapshot, right, locals)?;
            eval_binary(*op, lv, rv).map_err(|_| ())
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            let c = eval_expr_with_callee_check(snapshot, condition, locals)?;
            if c == Value::Bool(true) {
                eval_expr_with_callee_check(snapshot, then_branch, locals)
            } else {
                eval_expr_with_callee_check(snapshot, else_branch, locals)
            }
        }
        Expr::Widen { ty, value } | Expr::Convert { ty, value } => {
            let Value::Int { value, .. } = eval_expr_with_callee_check(snapshot, value, locals)?
            else {
                return Err(());
            };
            if fits(*ty, value) {
                Ok(Value::Int { ty: *ty, value })
            } else {
                Err(())
            }
        }
        Expr::Call {
            function: callee_id,
            args,
        } => {
            let mut arg_vals = Vec::with_capacity(args.len());
            for arg in args {
                arg_vals.push(eval_expr_with_callee_check(snapshot, arg, locals)?);
            }
            let callee = find_function(snapshot, callee_id).map_err(|_| ())?;
            if !check_callees_requires_at_runtime(snapshot, callee, &arg_vals) {
                return Err(());
            }
            let exec = execute(snapshot, callee_id, &arg_vals, MAX_STEPS).map_err(|_| ())?;
            Ok(exec.value)
        }
        Expr::ArrayLit { .. }
        | Expr::Index { .. }
        | Expr::RecordLit { .. }
        | Expr::Field { .. }
        | Expr::Variant { .. }
        | Expr::Match { .. } => Err(()),
    }
}

fn value_satisfies_type(snapshot: &Snapshot, ty: &TypeRef, value: &Value) -> bool {
    let mut stack = vec![(ty, value)];
    while let Some((cur_ty, cur_val)) = stack.pop() {
        match cur_ty {
            TypeRef::Primitive(prim) => match (prim, cur_val) {
                (Primitive::Bool, Value::Bool(_)) | (Primitive::Unit, Value::Unit) => {}
                (p, Value::Int { ty: vty, value: v }) if p == vty && fits(*p, *v) => {}
                _ => return false,
            },
            TypeRef::Named(tid) => {
                let types = &snapshot.program().types;
                let idx = types
                    .binary_search_by(|t| t.id.as_str().cmp(tid))
                    .expect("validated type");
                let td = &types[idx];
                if let Some(l1) = &td.l1 {
                    match (l1, cur_val) {
                        (L1Type::Array { elem, len }, Value::Array(items))
                            if items.len() == *len =>
                        {
                            for item in items {
                                stack.push((elem, item));
                            }
                        }
                        (
                            L1Type::Record { fields: def_fields },
                            Value::Record {
                                ty: val_ty,
                                fields: val_fields,
                            },
                        ) if val_ty == tid && val_fields.len() == def_fields.len() => {
                            for fdef in def_fields {
                                let Some((_, fv)) =
                                    val_fields.iter().find(|(k, _)| k == &fdef.name)
                                else {
                                    return false;
                                };
                                stack.push((&fdef.ty, fv));
                            }
                        }
                        (
                            L1Type::Enum { variants },
                            Value::Variant {
                                ty: val_ty,
                                variant,
                                payload,
                            },
                        ) if val_ty == tid => {
                            let Some(vdef) = variants.iter().find(|v| &v.name == variant) else {
                                return false;
                            };
                            match (&vdef.payload, payload) {
                                (Some(pt), Some(pv)) => stack.push((pt, pv)),
                                (None, None) => {}
                                _ => return false,
                            }
                        }
                        _ => return false,
                    }
                } else {
                    match (td.repr, cur_val) {
                        (Primitive::Bool, Value::Bool(_)) | (Primitive::Unit, Value::Unit) => {}
                        (p, Value::Int { ty: vty, value: v }) if p == *vty && fits(p, *v) => {
                            if let Some(bounds) = &td.bounds {
                                let min: i128 = bounds.min.parse().expect("validated min");
                                let max: i128 = bounds.max.parse().expect("validated max");
                                if !(min..=max).contains(v) {
                                    return false;
                                }
                            }
                        }
                        _ => return false,
                    }
                }
            }
        }
    }
    true
}

pub(crate) fn eval_pred_with_locals(
    pred: &Pred,
    locals: &BTreeMap<&str, Value>,
) -> Result<Value, String> {
    let params: Vec<(&str, Value)> = locals.iter().map(|(&k, v)| (k, v.clone())).collect();
    eval_pred(pred, &params, None)
}

pub(crate) fn eval_pred(
    pred: &Pred,
    params: &[(&str, Value)],
    result: Option<Value>,
) -> Result<Value, String> {
    match pred {
        Pred::Param(id) => Ok(params
            .iter()
            .find(|(pid, _)| pid == id)
            .expect("validated parameter")
            .1
            .clone()),
        Pred::Result => Ok(result.expect("validated result in ensures")),
        Pred::Int { ty, value } => Ok(Value::Int {
            ty: *ty,
            value: value.parse().expect("validated literal"),
        }),
        Pred::Bool(b) => Ok(Value::Bool(*b)),
        Pred::Unit => Ok(Value::Unit),
        Pred::Not(inner) => {
            let Value::Bool(b) = eval_pred(inner, params, result)? else {
                unreachable!("validated bool")
            };
            Ok(Value::Bool(!b))
        }
        Pred::Implies { left, right } => {
            let Value::Bool(lv) = eval_pred(left, params, result.clone())? else {
                unreachable!("validated bool")
            };
            if !lv {
                Ok(Value::Bool(true))
            } else {
                eval_pred(right, params, result)
            }
        }
        Pred::Binary { op, left, right } => {
            let lv = eval_pred(left, params, result.clone())?;
            if *op == Op::And && lv == Value::Bool(false) {
                return Ok(Value::Bool(false));
            }
            if *op == Op::Or && lv == Value::Bool(true) {
                return Ok(Value::Bool(true));
            }
            let rv = eval_pred(right, params, result)?;
            eval_binary(*op, lv, rv)
        }
        Pred::Widen { ty, value } => {
            let Value::Int { value, .. } = eval_pred(value, params, result)? else {
                unreachable!("validated integer")
            };
            Ok(Value::Int { ty: *ty, value })
        }
    }
}

fn eval_binary(op: Op, left: Value, right: Value) -> Result<Value, String> {
    match op {
        Op::Eq => return Ok(Value::Bool(left == right)),
        Op::And | Op::Or => return Ok(right),
        _ => {}
    }
    let (Value::Int { ty, value: a }, Value::Int { value: b, .. }) = (left, right) else {
        unreachable!("validated integer operands")
    };
    if op == Op::Lt {
        return Ok(Value::Bool(a < b));
    }
    if op == Op::Div && b == 0 {
        return Err("integer division by zero".into());
    }
    let number = match op {
        Op::Add => a.checked_add(b),
        Op::Sub => a.checked_sub(b),
        Op::Mul => a.checked_mul(b),
        Op::Div => a.checked_div(b),
        _ => unreachable!("integer arithmetic"),
    };
    match number {
        Some(value) if fits(ty, value) => Ok(Value::Int { ty, value }),
        _ => Err("checked arithmetic exceeded the integer domain".into()),
    }
}

// --- Sound Interval Propagation ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AbsVal {
    Int { ty: Primitive, min: i128, max: i128 },
    Bool { may_false: bool, may_true: bool },
    Unit,
}

impl AbsVal {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (
                Self::Int {
                    ty,
                    min: l1,
                    max: u1,
                },
                Self::Int {
                    min: l2, max: u2, ..
                },
            ) => Self::Int {
                ty,
                min: l1.min(l2),
                max: u1.max(u2),
            },
            (
                Self::Bool {
                    may_false: f1,
                    may_true: t1,
                },
                Self::Bool {
                    may_false: f2,
                    may_true: t2,
                },
            ) => Self::Bool {
                may_false: f1 || f2,
                may_true: t1 || t2,
            },
            (Self::Unit, Self::Unit) => Self::Unit,
            _ => unreachable!("mismatched abstract types"),
        }
    }
}

#[derive(Clone, Debug)]
struct AbsState {
    reachable: bool,
    vars: BTreeMap<String, AbsVal>,
    result: Option<AbsVal>,
}

impl AbsState {
    fn join(self, other: Self) -> Self {
        if !self.reachable {
            return other;
        }
        if !other.reachable {
            return self;
        }
        let vars = self
            .vars
            .into_iter()
            .map(|(k, v)| {
                let ov = other.vars[&k];
                (k, v.join(ov))
            })
            .collect();
        let result = match (self.result, other.result) {
            (Some(a), Some(b)) => Some(a.join(b)),
            _ => None,
        };
        Self {
            reachable: true,
            vars,
            result,
        }
    }
}

fn initial_abs_state(snapshot: &Snapshot, function: &Function) -> AbsState {
    let mut vars = BTreeMap::new();
    for param in &function.params {
        let abs = abs_for_type(snapshot, &param.ty);
        vars.insert(param.id.clone(), abs);
    }
    AbsState {
        reachable: true,
        vars,
        result: None,
    }
}

fn abs_for_type(snapshot: &Snapshot, ty: &TypeRef) -> AbsVal {
    match ty {
        TypeRef::Primitive(p) => abs_for_primitive(*p),
        TypeRef::Named(tid) => {
            let types = &snapshot.program().types;
            let idx = types
                .binary_search_by(|t| t.id.as_str().cmp(tid))
                .expect("validated type");
            let td = &types[idx];
            if let Some(bounds) = &td.bounds {
                AbsVal::Int {
                    ty: td.repr,
                    min: bounds.min.parse().expect("validated min"),
                    max: bounds.max.parse().expect("validated max"),
                }
            } else {
                abs_for_primitive(td.repr)
            }
        }
    }
}

fn abs_for_primitive(prim: Primitive) -> AbsVal {
    match prim.integer_bounds() {
        Some((min, max)) => AbsVal::Int { ty: prim, min, max },
        None if prim == Primitive::Bool => AbsVal::Bool {
            may_false: true,
            may_true: true,
        },
        None => AbsVal::Unit,
    }
}

fn verify_intervals(
    snapshot: &Snapshot,
    function: &Function,
    specs: &[ObligationSpec],
) -> Vec<ObligationResult> {
    let verifier = EXACT_VERIFIER.to_owned();
    let mut state = initial_abs_state(snapshot, function);
    let mut req_safe_results = Vec::with_capacity(function.requires.len());

    for req in &function.requires {
        let (_, safe) = eval_pred_abs(&state, req);
        req_safe_results.push(safe);
        state = assume_pred(state, req, true);
    }
    // Second pass tightens relational constraints across requires clauses.
    for _ in 0..2 {
        if !state.reachable {
            break;
        }
        for req in &function.requires {
            state = assume_pred(state, req, true);
        }
    }

    let pre_sat = if !state.reachable {
        Status::Disproved
    } else if find_sample_witness(function, &state) {
        Status::Verified
    } else {
        Status::Unknown
    };

    if pre_sat == Status::Disproved {
        return specs
            .iter()
            .enumerate()
            .map(|(i, spec)| match spec.kind {
                ObligationKind::PredicateSafety if spec.id.contains(":requires:") => {
                    let idx = spec.index.expect("index");
                    let safe = req_safe_results[idx];
                    ObligationResult {
                        status: if safe {
                            Status::Verified
                        } else {
                            Status::Unknown
                        },
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: if safe {
                            format!("requires[{idx}] proved safe by interval propagation")
                        } else {
                            "interval propagation inconclusive".into()
                        },
                    }
                }
                ObligationKind::PreconditionSat => ObligationResult {
                    status: Status::Disproved,
                    vacuous: false,
                    verifier: verifier.clone(),
                    counterexample: None,
                    detail: "interval propagation proved requires unsatisfiable (vacuous)".into(),
                },
                _ => {
                    let _ = i;
                    ObligationResult {
                        status: Status::Verified,
                        vacuous: true,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: "vacuously verified (precondition is unsatisfiable)".into(),
                    }
                }
            })
            .collect();
    }

    let (body_val, body_safe) = eval_body_abs(snapshot, function, &state, 0);
    let mut ensures_state = state.clone();
    ensures_state.result = Some(body_val);

    specs
        .iter()
        .map(|spec| match spec.kind {
            ObligationKind::PredicateSafety => {
                let idx = spec.index.expect("index");
                if spec.id.contains(":requires:") {
                    if req_safe_results[idx] {
                        ObligationResult {
                            status: Status::Verified,
                            vacuous: false,
                            verifier: verifier.clone(),
                            counterexample: None,
                            detail: format!("requires[{idx}] proved safe by interval propagation"),
                        }
                    } else {
                        unknown_interval(&verifier)
                    }
                } else {
                    let (_, ens_safe) = eval_pred_abs(&ensures_state, &function.ensures[idx]);
                    if body_safe && ens_safe {
                        ObligationResult {
                            status: Status::Verified,
                            vacuous: false,
                            verifier: verifier.clone(),
                            counterexample: None,
                            detail: format!("ensures[{idx}] proved safe by interval propagation"),
                        }
                    } else {
                        unknown_interval(&verifier)
                    }
                }
            }
            ObligationKind::PreconditionSat => ObligationResult {
                status: pre_sat,
                vacuous: false,
                verifier: verifier.clone(),
                counterexample: None,
                detail: if pre_sat == Status::Verified {
                    "found concrete witness satisfying parameter refinements and requires".into()
                } else {
                    "interval propagation could not confirm precondition satisfiability".into()
                },
            },
            ObligationKind::Safety => {
                if body_safe {
                    ObligationResult {
                        status: Status::Verified,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: "body execution proved safe by interval propagation".into(),
                    }
                } else {
                    unknown_interval(&verifier)
                }
            }
            ObligationKind::Postcondition => {
                let idx = spec.index.expect("index");
                if check_postcondition_interval(
                    snapshot,
                    function,
                    &state,
                    &ensures_state,
                    &function.ensures[idx],
                ) {
                    ObligationResult {
                        status: Status::Verified,
                        vacuous: false,
                        verifier: verifier.clone(),
                        counterexample: None,
                        detail: format!("ensures[{idx}] proved by interval propagation"),
                    }
                } else {
                    unknown_interval(&verifier)
                }
            }
        })
        .collect()
}

fn unknown_interval(verifier: &str) -> ObligationResult {
    ObligationResult {
        status: Status::Unknown,
        vacuous: false,
        verifier: verifier.to_owned(),
        counterexample: None,
        detail: "domain exceeds exact limit and interval propagation was inconclusive".into(),
    }
}

fn check_postcondition_interval(
    snapshot: &Snapshot,
    function: &Function,
    param_state: &AbsState,
    ensures_state: &AbsState,
    pred: &Pred,
) -> bool {
    let (val, safe) = eval_pred_abs(ensures_state, pred);
    if !safe {
        return false;
    }
    if matches!(
        val,
        AbsVal::Bool {
            may_false: false,
            may_true: true
        }
    ) {
        return true;
    }
    if let Pred::Implies { left, right } = pred {
        // Re-evaluate body under narrowed parameter assumptions from `left` if
        // `left` does not reference `result`.
        if !pred_uses_result(left) {
            let narrowed_params = assume_pred(param_state.clone(), left, true);
            if !narrowed_params.reachable {
                return true;
            }
            let (narrow_res, _) = eval_body_abs(snapshot, function, &narrowed_params, 0);
            let mut narrow_ens = narrowed_params;
            narrow_ens.result = Some(narrow_res);
            let (r_val, r_safe) = eval_pred_abs(&narrow_ens, right);
            return r_safe
                && matches!(
                    r_val,
                    AbsVal::Bool {
                        may_false: false,
                        may_true: true
                    }
                );
        }
    }
    false
}

fn pred_uses_result(pred: &Pred) -> bool {
    match pred {
        Pred::Result => true,
        Pred::Not(inner) | Pred::Widen { value: inner, .. } => pred_uses_result(inner),
        Pred::Implies { left, right } | Pred::Binary { left, right, .. } => {
            pred_uses_result(left) || pred_uses_result(right)
        }
        Pred::Param(_) | Pred::Int { .. } | Pred::Bool(_) | Pred::Unit => false,
    }
}

fn find_sample_witness(function: &Function, state: &AbsState) -> bool {
    if !state.reachable {
        return false;
    }
    let candidates = [
        function
            .params
            .iter()
            .map(|p| sample_val(state.vars[&p.id], false))
            .collect::<Vec<_>>(),
        function
            .params
            .iter()
            .map(|p| sample_val(state.vars[&p.id], true))
            .collect::<Vec<_>>(),
    ];
    for args in candidates {
        let env: Vec<(&str, Value)> = function
            .params
            .iter()
            .zip(&args)
            .map(|(p, v)| (p.id.as_str(), v.clone()))
            .collect();
        if function
            .requires
            .iter()
            .all(|req| eval_pred(req, &env, None) == Ok(Value::Bool(true)))
        {
            return true;
        }
    }
    false
}

fn sample_val(abs: AbsVal, prefer_high: bool) -> Value {
    match abs {
        AbsVal::Int { ty, min, max } => Value::Int {
            ty,
            value: if prefer_high { max } else { min },
        },
        AbsVal::Bool {
            may_false,
            may_true,
        } => {
            if prefer_high && may_true {
                Value::Bool(true)
            } else if may_false {
                Value::Bool(false)
            } else {
                Value::Bool(true)
            }
        }
        AbsVal::Unit => Value::Unit,
    }
}

fn eval_body_abs(
    snapshot: &Snapshot,
    function: &Function,
    param_state: &AbsState,
    depth: usize,
) -> (AbsVal, bool) {
    let mut state = param_state.clone();
    let mut all_safe = true;
    for stmt in &function.body {
        match stmt {
            Stmt::Let { binding, value } => {
                let (val, safe) = eval_expr_abs(snapshot, &state, value, depth);
                all_safe &= safe;
                let (checked, in_bounds) = check_type_bounds_abs(snapshot, &binding.ty, val);
                all_safe &= in_bounds;
                state.vars.insert(binding.id.clone(), checked);
            }
            Stmt::ForRange { .. } => return (AbsVal::Unit, false),
            Stmt::Return(expr) => {
                let (val, safe) = eval_expr_abs(snapshot, &state, expr, depth);
                all_safe &= safe;
                let (checked, in_bounds) = check_type_bounds_abs(snapshot, &function.result, val);
                all_safe &= in_bounds;
                return (checked, all_safe);
            }
        }
    }
    unreachable!("validated function ends in return")
}

fn check_type_bounds_abs(snapshot: &Snapshot, ty: &TypeRef, val: AbsVal) -> (AbsVal, bool) {
    let TypeRef::Named(tid) = ty else {
        return (val, true);
    };
    let types = &snapshot.program().types;
    let idx = types
        .binary_search_by(|t| t.id.as_str().cmp(tid))
        .expect("validated type");
    let Some(bounds) = &types[idx].bounds else {
        return (val, true);
    };
    let b_min: i128 = bounds.min.parse().expect("validated min");
    let b_max: i128 = bounds.max.parse().expect("validated max");
    let AbsVal::Int { ty, min, max } = val else {
        unreachable!("refined type is integer");
    };
    let safe = min >= b_min && max <= b_max;
    let c_min = min.max(b_min);
    let c_max = max.min(b_max);
    if c_min > c_max {
        (
            AbsVal::Int {
                ty,
                min: b_min,
                max: b_max,
            },
            false,
        )
    } else {
        (
            AbsVal::Int {
                ty,
                min: c_min,
                max: c_max,
            },
            safe,
        )
    }
}

fn eval_expr_abs(
    snapshot: &Snapshot,
    state: &AbsState,
    expr: &Expr,
    depth: usize,
) -> (AbsVal, bool) {
    match expr {
        Expr::Read(id) => (state.vars[id.as_str()], true),
        Expr::Int { ty, value } => {
            let n: i128 = value.parse().expect("validated literal");
            (
                AbsVal::Int {
                    ty: *ty,
                    min: n,
                    max: n,
                },
                true,
            )
        }
        Expr::Bool(b) => (
            AbsVal::Bool {
                may_false: !b,
                may_true: *b,
            },
            true,
        ),
        Expr::Unit => (AbsVal::Unit, true),
        Expr::Binary { op, left, right } => {
            let (lv, ls) = eval_expr_abs(snapshot, state, left, depth);
            match op {
                Op::And => {
                    let AbsVal::Bool {
                        may_false: lf,
                        may_true: lt,
                    } = lv
                    else {
                        unreachable!()
                    };
                    if !lt {
                        return (lv, ls);
                    }
                    let rhs_state = assume_expr(snapshot, state.clone(), left, true);
                    let (rv, rs) = if rhs_state.reachable {
                        eval_expr_abs(snapshot, &rhs_state, right, depth)
                    } else {
                        (
                            AbsVal::Bool {
                                may_false: true,
                                may_true: true,
                            },
                            true,
                        )
                    };
                    let AbsVal::Bool {
                        may_false: rf,
                        may_true: rt,
                    } = rv
                    else {
                        unreachable!()
                    };
                    (
                        AbsVal::Bool {
                            may_false: lf || rf,
                            may_true: lt && rt,
                        },
                        ls && (!rhs_state.reachable || rs),
                    )
                }
                Op::Or => {
                    let AbsVal::Bool {
                        may_false: lf,
                        may_true: lt,
                    } = lv
                    else {
                        unreachable!()
                    };
                    if !lf {
                        return (lv, ls);
                    }
                    let rhs_state = assume_expr(snapshot, state.clone(), left, false);
                    let (rv, rs) = if rhs_state.reachable {
                        eval_expr_abs(snapshot, &rhs_state, right, depth)
                    } else {
                        (
                            AbsVal::Bool {
                                may_false: true,
                                may_true: true,
                            },
                            true,
                        )
                    };
                    let AbsVal::Bool {
                        may_false: rf,
                        may_true: rt,
                    } = rv
                    else {
                        unreachable!()
                    };
                    (
                        AbsVal::Bool {
                            may_false: lf && rf,
                            may_true: lt || rt,
                        },
                        ls && (!rhs_state.reachable || rs),
                    )
                }
                _ => {
                    let (rv, rs) = eval_expr_abs(snapshot, state, right, depth);
                    let (val, op_safe) = eval_binary_abs(*op, lv, rv);
                    (val, ls && rs && op_safe)
                }
            }
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            let (cv, cs) = eval_expr_abs(snapshot, state, condition, depth);
            let AbsVal::Bool {
                may_false,
                may_true,
            } = cv
            else {
                unreachable!()
            };
            let then_state = if may_true {
                assume_expr(snapshot, state.clone(), condition, true)
            } else {
                AbsState {
                    reachable: false,
                    ..state.clone()
                }
            };
            let else_state = if may_false {
                assume_expr(snapshot, state.clone(), condition, false)
            } else {
                AbsState {
                    reachable: false,
                    ..state.clone()
                }
            };
            match (then_state.reachable, else_state.reachable) {
                (true, true) => {
                    let (tv, ts) = eval_expr_abs(snapshot, &then_state, then_branch, depth);
                    let (ev, es) = eval_expr_abs(snapshot, &else_state, else_branch, depth);
                    (tv.join(ev), cs && ts && es)
                }
                (true, false) => {
                    let (tv, ts) = eval_expr_abs(snapshot, &then_state, then_branch, depth);
                    (tv, cs && ts)
                }
                (false, true) => {
                    let (ev, es) = eval_expr_abs(snapshot, &else_state, else_branch, depth);
                    (ev, cs && es)
                }
                (false, false) => (eval_expr_abs(snapshot, state, then_branch, depth).0, false),
            }
        }
        Expr::Widen { ty, value } => {
            let (val, safe) = eval_expr_abs(snapshot, state, value, depth);
            let AbsVal::Int { min, max, .. } = val else {
                unreachable!("validated integer")
            };
            (AbsVal::Int { ty: *ty, min, max }, safe)
        }
        Expr::Convert { ty, value } => {
            let (val, safe) = eval_expr_abs(snapshot, state, value, depth);
            let AbsVal::Int { min, max, .. } = val else {
                unreachable!("validated integer")
            };
            let (t_min, t_max) = ty.integer_bounds().expect("integer target");
            let fits_target = min >= t_min && max <= t_max;
            let c_min = min.max(t_min);
            let c_max = max.min(t_max);
            if c_min > c_max {
                (
                    AbsVal::Int {
                        ty: *ty,
                        min: t_min,
                        max: t_max,
                    },
                    false,
                )
            } else {
                (
                    AbsVal::Int {
                        ty: *ty,
                        min: c_min,
                        max: c_max,
                    },
                    safe && fits_target,
                )
            }
        }
        Expr::Call {
            function: callee_id,
            args,
        } => {
            let callee = find_function(snapshot, callee_id).expect("validated callee");
            if depth >= MAX_ABS_CALL_DEPTH {
                return (abs_for_type(snapshot, &callee.result), false);
            }
            let mut callee_vars = BTreeMap::new();
            let mut args_safe = true;
            for (param, arg) in callee.params.iter().zip(args) {
                let (av, asafe) = eval_expr_abs(snapshot, state, arg, depth);
                args_safe &= asafe;
                let (checked, in_bounds) = check_type_bounds_abs(snapshot, &param.ty, av);
                args_safe &= in_bounds;
                callee_vars.insert(param.id.clone(), checked);
            }
            let callee_state = AbsState {
                reachable: true,
                vars: callee_vars,
                result: None,
            };
            for req in &callee.requires {
                let (rv, rs) = eval_pred_abs(&callee_state, req);
                args_safe &= rs
                    && matches!(
                        rv,
                        AbsVal::Bool {
                            may_false: false,
                            may_true: true
                        }
                    );
            }
            let (res_val, body_safe) = eval_body_abs(snapshot, callee, &callee_state, depth + 1);
            (res_val, args_safe && body_safe)
        }
        Expr::ArrayLit { .. }
        | Expr::Index { .. }
        | Expr::RecordLit { .. }
        | Expr::Field { .. }
        | Expr::Variant { .. }
        | Expr::Match { .. } => (AbsVal::Unit, false),
    }
}

fn eval_pred_abs(state: &AbsState, pred: &Pred) -> (AbsVal, bool) {
    match pred {
        Pred::Param(id) => (state.vars[id.as_str()], true),
        Pred::Result => (state.result.expect("result in ensures"), true),
        Pred::Int { ty, value } => {
            let n: i128 = value.parse().expect("validated literal");
            (
                AbsVal::Int {
                    ty: *ty,
                    min: n,
                    max: n,
                },
                true,
            )
        }
        Pred::Bool(b) => (
            AbsVal::Bool {
                may_false: !b,
                may_true: *b,
            },
            true,
        ),
        Pred::Unit => (AbsVal::Unit, true),
        Pred::Not(inner) => {
            let (v, s) = eval_pred_abs(state, inner);
            let AbsVal::Bool {
                may_false,
                may_true,
            } = v
            else {
                unreachable!()
            };
            (
                AbsVal::Bool {
                    may_false: may_true,
                    may_true: may_false,
                },
                s,
            )
        }
        Pred::Implies { left, right } => {
            let (lv, ls) = eval_pred_abs(state, left);
            let AbsVal::Bool {
                may_false: lf,
                may_true: lt,
            } = lv
            else {
                unreachable!()
            };
            if !lt {
                return (
                    AbsVal::Bool {
                        may_false: false,
                        may_true: true,
                    },
                    ls,
                );
            }
            let rhs_state = assume_pred(state.clone(), left, true);
            if !rhs_state.reachable {
                return (
                    AbsVal::Bool {
                        may_false: false,
                        may_true: true,
                    },
                    ls,
                );
            }
            let (rv, rs) = eval_pred_abs(&rhs_state, right);
            let AbsVal::Bool {
                may_false: rf,
                may_true: rt,
            } = rv
            else {
                unreachable!()
            };
            (
                AbsVal::Bool {
                    may_false: lt && rf,
                    may_true: lf || (lt && rt),
                },
                ls && rs,
            )
        }
        Pred::Binary { op, left, right } => {
            let (lv, ls) = eval_pred_abs(state, left);
            match op {
                Op::And => {
                    let AbsVal::Bool {
                        may_false: lf,
                        may_true: lt,
                    } = lv
                    else {
                        unreachable!()
                    };
                    if !lt {
                        return (lv, ls);
                    }
                    let rhs_state = assume_pred(state.clone(), left, true);
                    if !rhs_state.reachable {
                        return (
                            AbsVal::Bool {
                                may_false: true,
                                may_true: false,
                            },
                            ls,
                        );
                    }
                    let (rv, rs) = eval_pred_abs(&rhs_state, right);
                    let AbsVal::Bool {
                        may_false: rf,
                        may_true: rt,
                    } = rv
                    else {
                        unreachable!()
                    };
                    (
                        AbsVal::Bool {
                            may_false: lf || rf,
                            may_true: lt && rt,
                        },
                        ls && rs,
                    )
                }
                Op::Or => {
                    let AbsVal::Bool {
                        may_false: lf,
                        may_true: lt,
                    } = lv
                    else {
                        unreachable!()
                    };
                    if !lf {
                        return (lv, ls);
                    }
                    let rhs_state = assume_pred(state.clone(), left, false);
                    if !rhs_state.reachable {
                        return (
                            AbsVal::Bool {
                                may_false: false,
                                may_true: true,
                            },
                            ls,
                        );
                    }
                    let (rv, rs) = eval_pred_abs(&rhs_state, right);
                    let AbsVal::Bool {
                        may_false: rf,
                        may_true: rt,
                    } = rv
                    else {
                        unreachable!()
                    };
                    (
                        AbsVal::Bool {
                            may_false: lf && rf,
                            may_true: lt || rt,
                        },
                        ls && rs,
                    )
                }
                _ => {
                    let (rv, rs) = eval_pred_abs(state, right);
                    let (val, op_safe) = eval_binary_abs(*op, lv, rv);
                    (val, ls && rs && op_safe)
                }
            }
        }
        Pred::Widen { ty, value } => {
            let (val, safe) = eval_pred_abs(state, value);
            let AbsVal::Int { min, max, .. } = val else {
                unreachable!("validated integer")
            };
            (AbsVal::Int { ty: *ty, min, max }, safe)
        }
    }
}

fn eval_binary_abs(op: Op, left: AbsVal, right: AbsVal) -> (AbsVal, bool) {
    match op {
        Op::Eq => {
            let val = match (left, right) {
                (
                    AbsVal::Int {
                        min: l1, max: u1, ..
                    },
                    AbsVal::Int {
                        min: l2, max: u2, ..
                    },
                ) => {
                    let can_eq = l1 <= u2 && l2 <= u1;
                    let must_eq = l1 == u1 && l2 == u2 && l1 == l2;
                    AbsVal::Bool {
                        may_false: !must_eq,
                        may_true: can_eq,
                    }
                }
                (
                    AbsVal::Bool {
                        may_false: f1,
                        may_true: t1,
                    },
                    AbsVal::Bool {
                        may_false: f2,
                        may_true: t2,
                    },
                ) => {
                    let can_eq = (f1 && f2) || (t1 && t2);
                    let can_ne = (f1 && t2) || (t1 && f2);
                    AbsVal::Bool {
                        may_false: can_ne,
                        may_true: can_eq,
                    }
                }
                (AbsVal::Unit, AbsVal::Unit) => AbsVal::Bool {
                    may_false: false,
                    may_true: true,
                },
                _ => unreachable!("validated eq"),
            };
            (val, true)
        }
        Op::Lt => {
            let (
                AbsVal::Int {
                    min: l1, max: u1, ..
                },
                AbsVal::Int {
                    min: l2, max: u2, ..
                },
            ) = (left, right)
            else {
                unreachable!("validated lt")
            };
            (
                AbsVal::Bool {
                    may_false: u1 >= l2,
                    may_true: l1 < u2,
                },
                true,
            )
        }
        Op::Add | Op::Sub | Op::Mul | Op::Div => {
            let (
                AbsVal::Int {
                    ty,
                    min: l1,
                    max: u1,
                },
                AbsVal::Int {
                    min: l2, max: u2, ..
                },
            ) = (left, right)
            else {
                unreachable!("validated arith")
            };
            let (ty_min, ty_max) = ty.integer_bounds().expect("integer bounds");
            let range = match op {
                Op::Add => l1.checked_add(l2).zip(u1.checked_add(u2)),
                Op::Sub => l1.checked_sub(u2).zip(u1.checked_sub(l2)),
                Op::Mul => {
                    let products = [
                        l1.checked_mul(l2),
                        l1.checked_mul(u2),
                        u1.checked_mul(l2),
                        u1.checked_mul(u2),
                    ];
                    if let [Some(p1), Some(p2), Some(p3), Some(p4)] = products {
                        let min = p1.min(p2).min(p3).min(p4);
                        let max = p1.max(p2).max(p3).max(p4);
                        Some((min, max))
                    } else {
                        None
                    }
                }
                Op::Div => {
                    let zero_in_r = (l2..=u2).contains(&0);
                    let signed_min_neg1 = ty_min < 0 && l1 == ty_min && (l2..=u2).contains(&-1);
                    if zero_in_r || signed_min_neg1 {
                        None
                    } else {
                        let quotients = [
                            l1.checked_div(l2),
                            l1.checked_div(u2),
                            u1.checked_div(l2),
                            u1.checked_div(u2),
                        ];
                        if let [Some(q1), Some(q2), Some(q3), Some(q4)] = quotients {
                            let min = q1.min(q2).min(q3).min(q4);
                            let max = q1.max(q2).max(q3).max(q4);
                            Some((min, max))
                        } else {
                            None
                        }
                    }
                }
                _ => unreachable!(),
            };
            match range {
                Some((r_min, r_max)) if r_min >= ty_min && r_max <= ty_max => (
                    AbsVal::Int {
                        ty,
                        min: r_min,
                        max: r_max,
                    },
                    true,
                ),
                Some((r_min, r_max)) => {
                    let c_min = r_min.max(ty_min);
                    let c_max = r_max.min(ty_max);
                    if c_min <= c_max {
                        (
                            AbsVal::Int {
                                ty,
                                min: c_min,
                                max: c_max,
                            },
                            false,
                        )
                    } else {
                        (
                            AbsVal::Int {
                                ty,
                                min: ty_min,
                                max: ty_max,
                            },
                            false,
                        )
                    }
                }
                None => (
                    AbsVal::Int {
                        ty,
                        min: ty_min,
                        max: ty_max,
                    },
                    false,
                ),
            }
        }
        Op::And | Op::Or => unreachable!("handled in caller"),
    }
}

fn assume_pred(mut state: AbsState, pred: &Pred, truth: bool) -> AbsState {
    if !state.reachable {
        return state;
    }
    match pred {
        Pred::Bool(b) => {
            if *b != truth {
                state.reachable = false;
            }
            state
        }
        Pred::Not(inner) => assume_pred(state, inner, !truth),
        Pred::Param(id) => {
            if let Some(AbsVal::Bool {
                may_false,
                may_true,
            }) = state.vars.get_mut(id.as_str())
            {
                if truth {
                    *may_false = false;
                } else {
                    *may_true = false;
                }
                if !*may_false && !*may_true {
                    state.reachable = false;
                }
            }
            state
        }
        Pred::Result => {
            if let Some(AbsVal::Bool {
                may_false,
                may_true,
            }) = &mut state.result
            {
                if truth {
                    *may_false = false;
                } else {
                    *may_true = false;
                }
                if !*may_false && !*may_true {
                    state.reachable = false;
                }
            }
            state
        }
        Pred::Implies { left, right } => {
            if truth {
                let s1 = assume_pred(state.clone(), left, false);
                let s2 = assume_pred(state, right, true);
                s1.join(s2)
            } else {
                let s1 = assume_pred(state, left, true);
                assume_pred(s1, right, false)
            }
        }
        Pred::Binary {
            op: Op::And,
            left,
            right,
        } => {
            if truth {
                let s1 = assume_pred(state, left, true);
                assume_pred(s1, right, true)
            } else {
                let s1 = assume_pred(state.clone(), left, false);
                let s2 = assume_pred(state, right, false);
                s1.join(s2)
            }
        }
        Pred::Binary {
            op: Op::Or,
            left,
            right,
        } => {
            if truth {
                let s1 = assume_pred(state.clone(), left, true);
                let s2 = assume_pred(state, right, true);
                s1.join(s2)
            } else {
                let s1 = assume_pred(state, left, false);
                assume_pred(s1, right, false)
            }
        }
        Pred::Binary {
            op: Op::Lt,
            left,
            right,
        } => {
            let (lv, _) = eval_pred_abs(&state, left);
            let (rv, _) = eval_pred_abs(&state, right);
            let (
                AbsVal::Int {
                    min: l_min,
                    max: l_max,
                    ..
                },
                AbsVal::Int {
                    min: r_min,
                    max: r_max,
                    ..
                },
            ) = (lv, rv)
            else {
                return state;
            };
            if truth {
                if l_min >= r_max {
                    state.reachable = false;
                    return state;
                }
                narrow_pred_int(&mut state, left, None, r_max.checked_sub(1));
                narrow_pred_int(&mut state, right, l_min.checked_add(1), None);
            } else {
                if l_max < r_min {
                    state.reachable = false;
                    return state;
                }
                narrow_pred_int(&mut state, left, Some(r_min), None);
                narrow_pred_int(&mut state, right, None, Some(l_max));
            }
            state
        }
        Pred::Binary {
            op: Op::Eq,
            left,
            right,
        } => {
            let (lv, _) = eval_pred_abs(&state, left);
            let (rv, _) = eval_pred_abs(&state, right);
            match (lv, rv) {
                (
                    AbsVal::Int {
                        min: l_min,
                        max: l_max,
                        ..
                    },
                    AbsVal::Int {
                        min: r_min,
                        max: r_max,
                        ..
                    },
                ) => {
                    if truth {
                        let i_min = l_min.max(r_min);
                        let i_max = l_max.min(r_max);
                        if i_min > i_max {
                            state.reachable = false;
                            return state;
                        }
                        narrow_pred_int(&mut state, left, Some(i_min), Some(i_max));
                        narrow_pred_int(&mut state, right, Some(i_min), Some(i_max));
                    } else if l_min == l_max && r_min == r_max && l_min == r_min {
                        state.reachable = false;
                    } else if r_min == r_max {
                        if l_min == r_min {
                            narrow_pred_int(&mut state, left, r_min.checked_add(1), None);
                        } else if l_max == r_min {
                            narrow_pred_int(&mut state, left, None, r_min.checked_sub(1));
                        }
                    } else if l_min == l_max {
                        if r_min == l_min {
                            narrow_pred_int(&mut state, right, l_min.checked_add(1), None);
                        } else if r_max == l_min {
                            narrow_pred_int(&mut state, right, None, l_min.checked_sub(1));
                        }
                    }
                }
                (
                    AbsVal::Bool {
                        may_false: lf,
                        may_true: lt,
                    },
                    AbsVal::Bool {
                        may_false: rf,
                        may_true: rt,
                    },
                ) if truth => {
                    let nf = lf && rf;
                    let nt = lt && rt;
                    if !nf && !nt {
                        state.reachable = false;
                    } else {
                        narrow_pred_bool(&mut state, left, nf, nt);
                        narrow_pred_bool(&mut state, right, nf, nt);
                    }
                }
                _ => {}
            }
            state
        }
        _ => state,
    }
}

fn assume_expr(snapshot: &Snapshot, mut state: AbsState, expr: &Expr, truth: bool) -> AbsState {
    if !state.reachable {
        return state;
    }
    match expr {
        Expr::Bool(b) => {
            if *b != truth {
                state.reachable = false;
            }
            state
        }
        Expr::Read(id) => {
            if let Some(AbsVal::Bool {
                may_false,
                may_true,
            }) = state.vars.get_mut(id.as_str())
            {
                if truth {
                    *may_false = false;
                } else {
                    *may_true = false;
                }
                if !*may_false && !*may_true {
                    state.reachable = false;
                }
            }
            state
        }
        Expr::Binary {
            op: Op::Lt,
            left,
            right,
        } => {
            let (lv, _) = eval_expr_abs(snapshot, &state, left, 0);
            let (rv, _) = eval_expr_abs(snapshot, &state, right, 0);
            let (
                AbsVal::Int {
                    min: l_min,
                    max: l_max,
                    ..
                },
                AbsVal::Int {
                    min: r_min,
                    max: r_max,
                    ..
                },
            ) = (lv, rv)
            else {
                return state;
            };
            if truth {
                if l_min >= r_max {
                    state.reachable = false;
                    return state;
                }
                if let Expr::Read(id) = left.as_ref() {
                    narrow_var_int(&mut state, id, None, r_max.checked_sub(1));
                }
                if let Expr::Read(id) = right.as_ref() {
                    narrow_var_int(&mut state, id, l_min.checked_add(1), None);
                }
            } else {
                if l_max < r_min {
                    state.reachable = false;
                    return state;
                }
                if let Expr::Read(id) = left.as_ref() {
                    narrow_var_int(&mut state, id, Some(r_min), None);
                }
                if let Expr::Read(id) = right.as_ref() {
                    narrow_var_int(&mut state, id, None, Some(l_max));
                }
            }
            state
        }
        Expr::Binary {
            op: Op::Eq,
            left,
            right,
        } => {
            let (lv, _) = eval_expr_abs(snapshot, &state, left, 0);
            let (rv, _) = eval_expr_abs(snapshot, &state, right, 0);
            if let (
                AbsVal::Int {
                    min: l_min,
                    max: l_max,
                    ..
                },
                AbsVal::Int {
                    min: r_min,
                    max: r_max,
                    ..
                },
            ) = (lv, rv)
            {
                if truth {
                    let i_min = l_min.max(r_min);
                    let i_max = l_max.min(r_max);
                    if i_min > i_max {
                        state.reachable = false;
                        return state;
                    }
                    if let Expr::Read(id) = left.as_ref() {
                        narrow_var_int(&mut state, id, Some(i_min), Some(i_max));
                    }
                    if let Expr::Read(id) = right.as_ref() {
                        narrow_var_int(&mut state, id, Some(i_min), Some(i_max));
                    }
                } else if l_min == l_max && r_min == r_max && l_min == r_min {
                    state.reachable = false;
                }
            }
            state
        }
        _ => state,
    }
}

fn narrow_var_int(state: &mut AbsState, id: &str, new_min: Option<i128>, new_max: Option<i128>) {
    if let Some(AbsVal::Int { min, max, .. }) = state.vars.get_mut(id) {
        if let Some(nmin) = new_min {
            *min = (*min).max(nmin);
        }
        if let Some(nmax) = new_max {
            *max = (*max).min(nmax);
        }
        if *min > *max {
            state.reachable = false;
        }
    }
}

fn narrow_pred_int(
    state: &mut AbsState,
    pred: &Pred,
    new_min: Option<i128>,
    new_max: Option<i128>,
) {
    match pred {
        Pred::Param(id) => narrow_var_int(state, id, new_min, new_max),
        Pred::Result => {
            if let Some(AbsVal::Int { min, max, .. }) = &mut state.result {
                if let Some(nmin) = new_min {
                    *min = (*min).max(nmin);
                }
                if let Some(nmax) = new_max {
                    *max = (*max).min(nmax);
                }
                if *min > *max {
                    state.reachable = false;
                }
            }
        }
        _ => {}
    }
}

fn narrow_pred_bool(state: &mut AbsState, pred: &Pred, nf: bool, nt: bool) {
    let target = match pred {
        Pred::Param(id) => state.vars.get_mut(id.as_str()),
        Pred::Result => state.result.as_mut(),
        _ => None,
    };
    if let Some(AbsVal::Bool {
        may_false,
        may_true,
    }) = target
    {
        *may_false &= nf;
        *may_true &= nt;
        if !*may_false && !*may_true {
            state.reachable = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;

    #[test]
    fn interval_proves_adc_even_with_tiny_exact_threshold() {
        let snapshot = import_source(
            "module metrology;
type Adc12 = u16 where 0 <= value <= 4095;
fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures (sample == 0u16) ==> (result == 0u32)
    ensures (sample == 4095u16) ==> (result == 3300u32)
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}",
            None,
        )
        .unwrap();
        let fn_id = snapshot.resolve("metrology", "adc_to_mv").unwrap();
        let report = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                timeout_ms: 5_000,
                max_exact_domain: 1,
                solver: SolverOption::BuiltInOnly,
            },
        )
        .unwrap();
        assert!(report
            .obligations
            .iter()
            .all(|o| o.status == Status::Verified && !o.vacuous));
    }

    #[test]
    fn interval_detects_vacuous_u64_precondition() {
        let snapshot = import_source(
            "module m;
fn f(x: u64) -> u64
    requires x < 10u64 && x > 20u64
    ensures result == 0u64
{
    return 1u64;
}",
            None,
        )
        .unwrap();
        let fn_id = snapshot.resolve("m", "f").unwrap();
        let report = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                solver: SolverOption::BuiltInOnly,
                ..VerifyOptions::default()
            },
        )
        .unwrap();
        let pre = report
            .obligations
            .iter()
            .find(|o| o.kind == ObligationKind::PreconditionSat)
            .unwrap();
        assert_eq!(pre.status, Status::Disproved);
        assert!(!pre.vacuous);
        for ob in &report.obligations {
            if matches!(
                ob.kind,
                ObligationKind::Safety | ObligationKind::Postcondition
            ) {
                assert!(ob.vacuous);
            }
        }
    }

    #[test]
    fn interval_never_claims_verified_on_unproved_large_domain() {
        let snapshot = import_source(
            "module m;
fn f(x: u64, y: u64) -> u64
    ensures result == x + y
{
    return x + y;
}",
            None,
        )
        .unwrap();
        let fn_id = snapshot.resolve("m", "f").unwrap();
        let report = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                solver: SolverOption::BuiltInOnly,
                ..VerifyOptions::default()
            },
        )
        .unwrap();
        let safety = report
            .obligations
            .iter()
            .find(|o| o.kind == ObligationKind::Safety)
            .unwrap();
        assert_eq!(safety.status, Status::Unknown);
    }

    #[test]
    fn exact_division_by_zero_in_requires_is_short_circuited_when_guarded() {
        let snapshot = import_source(
            "module m;
fn f(x: u8) -> u8
    requires (x != 0u8) && ((10u8 / x) > 0u8)
    ensures result == x
{
    return x;
}",
            None,
        )
        .unwrap();
        let fn_id = snapshot.resolve("m", "f").unwrap();
        let report = verify_function(
            &snapshot,
            fn_id,
            &VerifyOptions {
                solver: SolverOption::BuiltInOnly,
                ..VerifyOptions::default()
            },
        )
        .unwrap();
        assert!(report
            .obligations
            .iter()
            .all(|o| o.status == Status::Verified && !o.vacuous));
    }

    #[test]
    fn disproved_adc_carries_replayed_counterexample_and_check_evidence_detects_staleness() {
        let broken = import_source(
            "module metrology;
type Adc12 = u16 where 0 <= value <= 4095;
fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures (sample == 0u16) ==> (result == 0u32)
    ensures (sample == 4095u16) ==> (result == 3300u32)
{
    return 0u32;
}",
            None,
        )
        .unwrap();
        let fn_id = broken.resolve("metrology", "adc_to_mv").unwrap();
        let report = verify_function(&broken, fn_id, &VerifyOptions::default()).unwrap();
        let post2 = report
            .obligations
            .iter()
            .find(|o| o.id == format!("{fn_id}:ensures:2"))
            .unwrap();
        assert_eq!(post2.status, Status::Disproved);
        let ce = post2.counterexample.as_ref().unwrap();
        assert!(ce.replayed);
        assert_eq!(
            ce.args,
            vec![Value::Int {
                ty: Primitive::U16,
                value: 4095
            }]
        );
        assert_eq!(
            ce.observed,
            Some(Value::Int {
                ty: Primitive::U32,
                value: 0
            })
        );
        assert!(replay_counterexample(&broken, ce).unwrap());

        // Check evidence on exact snapshot is fresh (Disproved)
        assert_eq!(check_evidence(&broken, post2), Status::Disproved);

        // Body edit (fixed adc) -> Stale, and replay returns false
        let fixed = import_source(
            "module metrology;
type Adc12 = u16 where 0 <= value <= 4095;
fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures (sample == 0u16) ==> (result == 0u32)
    ensures (sample == 4095u16) ==> (result == 3300u32)
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}",
            None,
        )
        .unwrap();
        assert_eq!(check_evidence(&fixed, post2), Status::Stale);
        assert!(!replay_counterexample(&fixed, ce).unwrap());

        // Referenced TypeDef bound edit -> Stale even though fn local revision unchanged
        let (_, manifest) = crate::export_source(&fixed).unwrap();
        let fixed_report = verify_function(
            &fixed,
            fixed.resolve("metrology", "adc_to_mv").unwrap(),
            &VerifyOptions::default(),
        )
        .unwrap();
        let fixed_safety = fixed_report
            .obligations
            .iter()
            .find(|o| o.kind == ObligationKind::Safety)
            .unwrap();
        assert_eq!(check_evidence(&fixed, fixed_safety), Status::Verified);

        let bound_edited = import_source(
            "module metrology;
type Adc12 = u16 where 0 <= value <= 4094;
fn adc_to_mv(sample: Adc12) -> u32
    ensures result <= 3300u32
    ensures (sample == 0u16) ==> (result == 0u32)
    ensures (sample == 4095u16) ==> (result == 3300u32)
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}",
            Some(&manifest),
        )
        .unwrap();
        assert_eq!(
            fixed.revision(&fixed_safety.function),
            bound_edited.revision(&fixed_safety.function)
        );
        assert_eq!(check_evidence(&bound_edited, fixed_safety), Status::Stale);

        // Callee change -> Stale
        let caller_base = import_source(
            "module m;
fn helper(x: u8) -> u8 { return x; }
fn main(x: u8) -> u8 ensures result == x { return helper(x); }",
            None,
        )
        .unwrap();
        let (_, caller_manifest) = crate::export_source(&caller_base).unwrap();
        let main_id = caller_base.resolve("m", "main").unwrap();
        let caller_report =
            verify_function(&caller_base, main_id, &VerifyOptions::default()).unwrap();
        let main_post = caller_report
            .obligations
            .iter()
            .find(|o| o.kind == ObligationKind::Postcondition)
            .unwrap();
        assert_eq!(check_evidence(&caller_base, main_post), Status::Verified);

        let caller_edited = import_source(
            "module m;
fn helper(x: u8) -> u8 { return 0u8; }
fn main(x: u8) -> u8 ensures result == x { return helper(x); }",
            Some(&caller_manifest),
        )
        .unwrap();
        assert_eq!(check_evidence(&caller_edited, main_post), Status::Stale);

        // Tampered formula_hash -> Stale
        let mut tampered = fixed_safety.clone();
        tampered.formula_hash.replace_range(
            0..1,
            if tampered.formula_hash.starts_with('0') {
                "1"
            } else {
                "0"
            },
        );
        assert_eq!(check_evidence(&fixed, &tampered), Status::Stale);
    }

    #[test]
    fn replay_fault_checks_refinements_requires_and_fault_function() {
        let snap = import_source(
            "module m;
type Small = u8 where 0 <= value <= 10;
fn callee(v: Small) -> u8 { return v; }
fn caller(x: Small) -> u8
    requires x > 0u8
{
    let y: u8 = x + 5u8;
    return callee(y);
}",
            None,
        )
        .unwrap();
        let caller_id = snap.resolve("m", "caller").unwrap();
        let callee_id = snap.resolve("m", "callee").unwrap();

        // Entry arg outside Small refinement -> false even though execution faults with refinement
        let bad_entry = Counterexample {
            function: caller_id.into(),
            args: vec![Value::Int {
                ty: Primitive::U8,
                value: 20,
            }],
            observed: None,
            fault: Some(Fault {
                code: "refinement".into(),
                function: caller_id.into(),
                steps: 1,
                message: String::new(),
            }),
            expected: "safe".into(),
            replayed: true,
        };
        assert!(!replay_counterexample(&snap, &bad_entry).unwrap());

        // Entry arg violates requires (x = 0) -> false even though 0 + 5 succeeds or faults
        let snap_div = import_source(
            "module m;
type Small = u8 where 0 <= value <= 10;
fn div_guard(x: Small) -> u8
    requires x > 0u8
{
    return 10u8 / x;
}",
            None,
        )
        .unwrap();
        let div_id = snap_div.resolve("m", "div_guard").unwrap();
        let bad_req = Counterexample {
            function: div_id.into(),
            args: vec![Value::Int {
                ty: Primitive::U8,
                value: 0,
            }],
            observed: None,
            fault: Some(Fault {
                code: "division_by_zero".into(),
                function: div_id.into(),
                steps: 5,
                message: String::new(),
            }),
            expected: "safe".into(),
            replayed: true,
        };
        assert!(!replay_counterexample(&snap_div, &bad_req).unwrap());

        // Genuine internal callee refinement fault at x = 6 (y = 11 > 10):
        // fault.function is callee_id, NOT caller_id.
        let wrong_fn = Counterexample {
            function: caller_id.into(),
            args: vec![Value::Int {
                ty: Primitive::U8,
                value: 6,
            }],
            observed: None,
            fault: Some(Fault {
                code: "refinement".into(),
                function: caller_id.into(),
                steps: 1,
                message: String::new(),
            }),
            expected: "safe".into(),
            replayed: true,
        };
        assert!(!replay_counterexample(&snap, &wrong_fn).unwrap());

        let exact_match = Counterexample {
            function: caller_id.into(),
            args: vec![Value::Int {
                ty: Primitive::U8,
                value: 6,
            }],
            observed: None,
            fault: Some(Fault {
                code: "refinement".into(),
                function: callee_id.into(),
                steps: 1,
                message: String::new(),
            }),
            expected: "safe".into(),
            replayed: true,
        };
        assert!(replay_counterexample(&snap, &exact_match).unwrap());
    }
}
