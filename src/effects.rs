//! Orthogonal effects, ownership/borrow aliasing, and unverified target constraints (M9).

use crate::model::*;
use crate::snapshot::Snapshot;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    ReadRegister(String),
    WriteRegister(String),
    ReadQueue(String),
    WriteQueue(String),
    Allocate,
    Block,
    Sleep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipMode {
    Owned,
    BorrowShared,
    BorrowMut,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionEffects {
    pub function: String,
    #[serde(default)]
    pub effects: Vec<EffectKind>,
    #[serde(default)]
    pub forbids: Vec<EffectKind>,
    #[serde(default)]
    pub params_ownership: Vec<(String, OwnershipMode)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetConstraint {
    pub name: String,
    pub status: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectReport {
    pub effective_effects: BTreeMap<String, Vec<EffectKind>>,
    pub unverified_target_constraints: Vec<TargetConstraint>,
}

pub fn default_unverified_target_constraints() -> Vec<TargetConstraint> {
    vec![
        TargetConstraint {
            name: "wcet".into(),
            status: "UNKNOWN".into(),
            detail: "Worst-case execution time is not measured or bounded on target silicon".into(),
        },
        TargetConstraint {
            name: "stack_budget".into(),
            status: "UNKNOWN".into(),
            detail:
                "Hardware stack frame depth and call overhead are not verified against target RAM"
                    .into(),
        },
        TargetConstraint {
            name: "mmio_memory_ordering".into(),
            status: "UNKNOWN".into(),
            detail: "Volatile MMIO barriers and peripheral register ordering are unverified".into(),
        },
        TargetConstraint {
            name: "dma_aliasing".into(),
            status: "UNKNOWN".into(),
            detail: "DMA bus-master aliasing and cache coherency are not modeled or verified"
                .into(),
        },
        TargetConstraint {
            name: "interrupt_latency".into(),
            status: "UNKNOWN".into(),
            detail: "ISR masking and interrupt response latency are unverified on target".into(),
        },
    ]
}

pub fn check_effects(
    snapshot: &Snapshot,
    profiles: &[FunctionEffects],
) -> Result<EffectReport, Diagnostic> {
    let program = snapshot.program();
    let fn_map: BTreeMap<&str, &Function> = program
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f))
        .collect();

    let mut profile_map: BTreeMap<&str, &FunctionEffects> = BTreeMap::new();
    let mut ownership_map: BTreeMap<&str, Vec<OwnershipMode>> = BTreeMap::new();

    for (idx, profile) in profiles.iter().enumerate() {
        let path = format!("/effects/{idx}");
        let Some(&func) = fn_map.get(profile.function.as_str()) else {
            return Err(Diagnostic::new(
                "unknown_reference",
                &format!("{path}/function"),
                format!("unknown function ID {}", profile.function),
                Some(&profile.function),
            ));
        };
        if profile_map.insert(func.id.as_str(), profile).is_some() {
            return Err(Diagnostic::new(
                "duplicate_profile",
                &format!("{path}/function"),
                format!("duplicate effect profile for function {}", func.id),
                Some(&func.id),
            ));
        }
        for eff in &profile.effects {
            if profile.forbids.contains(eff) {
                return Err(Diagnostic::new(
                    "forbidden_effect",
                    &format!("{path}/forbids"),
                    format!(
                        "function {} declares forbidden effect {eff:?}",
                        profile.function
                    ),
                    Some(&func.id),
                ));
            }
        }
        let mut modes = vec![OwnershipMode::Owned; func.params.len()];
        let mut seen_params = BTreeSet::new();
        for (p_idx, (param_key, mode)) in profile.params_ownership.iter().enumerate() {
            let Some(pos) = func
                .params
                .iter()
                .position(|p| &p.name == param_key || &p.id == param_key)
            else {
                return Err(Diagnostic::new(
                    "unknown_reference",
                    &format!("{path}/params_ownership/{p_idx}"),
                    format!(
                        "unknown parameter {param_key:?} on function {}",
                        profile.function
                    ),
                    Some(&func.id),
                ));
            };
            if !seen_params.insert(pos) {
                return Err(Diagnostic::new(
                    "duplicate_ownership",
                    &format!("{path}/params_ownership/{p_idx}"),
                    format!(
                        "duplicate ownership mode for parameter {param_key:?} on function {}",
                        profile.function
                    ),
                    Some(&func.id),
                ));
            }
            modes[pos] = *mode;
        }
        ownership_map.insert(func.id.as_str(), modes);
    }

    // Bottom-up propagation over the acyclic call graph (callees before callers).
    let order = topological_callee_first(snapshot)?;
    let mut effective: BTreeMap<&str, BTreeSet<EffectKind>> = BTreeMap::new();

    for fn_id in order {
        let mut set = BTreeSet::new();
        let profile = profile_map.get(fn_id).copied();
        if let Some(p) = profile {
            for eff in &p.effects {
                set.insert(eff.clone());
            }
        }
        for edge in snapshot.dependencies(fn_id) {
            if edge.kind != EdgeKind::Call {
                continue;
            }
            if let Some(callee_effects) = effective.get(edge.target.as_str()) {
                for eff in callee_effects {
                    if let Some(p) = profile {
                        if p.forbids.contains(eff) {
                            return Err(Diagnostic::new(
                                "forbidden_effect",
                                &format!("/functions/{fn_id}/effects"),
                                format!(
                                    "function {fn_id} forbids transitive effect {eff:?} from callee {}",
                                    edge.target
                                ),
                                Some(fn_id),
                            ));
                        }
                        if !p.effects.contains(eff) {
                            return Err(Diagnostic::new(
                                "undeclared_effect",
                                &format!("/functions/{fn_id}/effects"),
                                format!(
                                    "function {fn_id} calls {} with undeclared effect {eff:?}",
                                    edge.target
                                ),
                                Some(fn_id),
                            ));
                        }
                    }
                    set.insert(eff.clone());
                }
            }
        }
        effective.insert(fn_id, set);
    }

    for func in &program.functions {
        check_function_borrows(func, &ownership_map)?;
    }

    let effective_effects = effective
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.into_iter().collect()))
        .collect();

    Ok(EffectReport {
        effective_effects,
        unverified_target_constraints: default_unverified_target_constraints(),
    })
}

fn topological_callee_first(snapshot: &Snapshot) -> Result<Vec<&str>, Diagnostic> {
    let functions = &snapshot.program().functions;
    let mut in_degree: BTreeMap<&str, usize> =
        functions.iter().map(|f| (f.id.as_str(), 0)).collect();
    let mut callers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for f in functions {
        let mut callees = BTreeSet::new();
        for edge in snapshot.dependencies(&f.id) {
            if edge.kind == EdgeKind::Call {
                let target_id = functions
                    .iter()
                    .find(|callee| callee.id == edge.target)
                    .expect("validated callee")
                    .id
                    .as_str();
                if callees.insert(target_id) {
                    *in_degree.get_mut(f.id.as_str()).expect("function") += 1;
                    callers.entry(target_id).or_default().push(f.id.as_str());
                }
            }
        }
    }
    let mut ready: VecDeque<&str> = in_degree
        .iter()
        .filter_map(|(&id, &deg)| (deg == 0).then_some(id))
        .collect();
    let mut order = Vec::with_capacity(functions.len());
    while let Some(id) = ready.pop_front() {
        order.push(id);
        if let Some(parents) = callers.get(id) {
            for parent in parents {
                let deg = in_degree.get_mut(parent).expect("function");
                *deg -= 1;
                if *deg == 0 {
                    ready.push_back(parent);
                }
            }
        }
    }
    if order.len() != functions.len() {
        return Err(Diagnostic::new(
            "recursion",
            "/functions",
            "call graph must be acyclic",
            None,
        ));
    }
    Ok(order)
}

fn check_function_borrows(
    function: &Function,
    ownership_map: &BTreeMap<&str, Vec<OwnershipMode>>,
) -> Result<(), Diagnostic> {
    let mut stack: Vec<(&Expr, String)> = Vec::new();
    for (s, stmt) in function.body.iter().enumerate() {
        let base = format!("/functions/{}/body/{s}", function.id);
        match stmt {
            Stmt::Let { value, .. } => stack.push((value, format!("{base}/let/value"))),
            Stmt::ForRange {
                start,
                end,
                init,
                step,
                ..
            } => {
                stack.push((step, format!("{base}/for_range/step")));
                stack.push((init, format!("{base}/for_range/init")));
                stack.push((end, format!("{base}/for_range/end")));
                stack.push((start, format!("{base}/for_range/start")));
            }
            Stmt::Return(expr) => stack.push((expr, format!("{base}/return"))),
        }
    }
    while let Some((expr, path)) = stack.pop() {
        match expr {
            Expr::Read(_) | Expr::Int { .. } | Expr::Bool(_) | Expr::Unit => {}
            Expr::Binary { left, right, .. }
            | Expr::Index {
                array: left,
                index: right,
            } => {
                stack.push((right, format!("{path}/right")));
                stack.push((left, format!("{path}/left")));
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                stack.push((else_branch, format!("{path}/else")));
                stack.push((then_branch, format!("{path}/then")));
                stack.push((condition, format!("{path}/cond")));
            }
            Expr::Widen { value, .. }
            | Expr::Convert { value, .. }
            | Expr::Field { record: value, .. } => stack.push((value, format!("{path}/value"))),
            Expr::ArrayLit { items, .. } => {
                for (i, item) in items.iter().enumerate().rev() {
                    stack.push((item, format!("{path}/items/{i}")));
                }
            }
            Expr::RecordLit { fields, .. } => {
                for (i, field) in fields.iter().enumerate().rev() {
                    stack.push((&field.value, format!("{path}/fields/{i}")));
                }
            }
            Expr::Variant {
                payload: Some(p), ..
            } => stack.push((p, format!("{path}/payload"))),
            Expr::Variant { payload: None, .. } => {}
            Expr::Match { scrutinee, arms } => {
                for (i, arm) in arms.iter().enumerate().rev() {
                    stack.push((&arm.body, format!("{path}/arms/{i}")));
                }
                stack.push((scrutinee, format!("{path}/scrutinee")));
            }
            Expr::Call {
                function: callee,
                args,
            } => {
                if let Some(modes) = ownership_map.get(callee.as_str()) {
                    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
                    for (arg, &mode) in args.iter().zip(modes) {
                        if let Expr::Read(local_id) = arg {
                            let entry = counts.entry(local_id.as_str()).or_default();
                            match mode {
                                OwnershipMode::BorrowMut => entry.0 += 1,
                                OwnershipMode::BorrowShared => entry.1 += 1,
                                OwnershipMode::Owned => {}
                            }
                        }
                    }
                    for (local_id, (mut_count, shared_count)) in counts {
                        if mut_count >= 2 || (mut_count >= 1 && shared_count >= 1) {
                            return Err(Diagnostic::new(
                                "borrow_alias",
                                &format!("{path}/call/args"),
                                format!(
                                    "aliased mutable borrow of local binding {local_id} in call to {callee}"
                                ),
                                Some(&function.id),
                            ));
                        }
                    }
                }
                for (i, arg) in args.iter().enumerate().rev() {
                    stack.push((arg, format!("{path}/call/args/{i}")));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;

    #[test]
    fn effects_propagation_forbids_and_borrow_aliasing() {
        let src = "module drv;
type RegVal = u16;
fn leaf(x: RegVal) -> RegVal { return x; }
fn mid(a: RegVal, b: RegVal) -> RegVal { return leaf(a) + b; }
fn isr(v: RegVal) -> RegVal { return mid(v, v); }";
        let snap = import_source(src, None).unwrap();
        let leaf_id = snap.resolve("drv", "leaf").unwrap().to_owned();
        let mid_id = snap.resolve("drv", "mid").unwrap().to_owned();
        let isr_id = snap.resolve("drv", "isr").unwrap().to_owned();

        // Valid profiles
        let report = check_effects(
            &snap,
            &[
                FunctionEffects {
                    function: leaf_id.clone(),
                    effects: vec![EffectKind::ReadRegister("adc".into())],
                    forbids: vec![],
                    params_ownership: vec![("x".into(), OwnershipMode::BorrowShared)],
                },
                FunctionEffects {
                    function: mid_id.clone(),
                    effects: vec![EffectKind::ReadRegister("adc".into())],
                    forbids: vec![],
                    params_ownership: vec![
                        ("a".into(), OwnershipMode::BorrowShared),
                        ("b".into(), OwnershipMode::BorrowShared),
                    ],
                },
                FunctionEffects {
                    function: isr_id.clone(),
                    effects: vec![EffectKind::ReadRegister("adc".into())],
                    forbids: vec![EffectKind::Allocate, EffectKind::Block, EffectKind::Sleep],
                    params_ownership: vec![],
                },
            ],
        )
        .unwrap();
        assert_eq!(
            report.effective_effects[&isr_id],
            vec![EffectKind::ReadRegister("adc".into())]
        );
        assert!(report
            .unverified_target_constraints
            .iter()
            .all(|c| c.status == "UNKNOWN"));
        assert!(report
            .unverified_target_constraints
            .iter()
            .any(|c| c.name == "wcet"));

        // Undeclared transitive effect
        let err = check_effects(
            &snap,
            &[
                FunctionEffects {
                    function: leaf_id.clone(),
                    effects: vec![EffectKind::ReadRegister("adc".into())],
                    forbids: vec![],
                    params_ownership: vec![],
                },
                FunctionEffects {
                    function: isr_id.clone(),
                    effects: vec![],
                    forbids: vec![],
                    params_ownership: vec![],
                },
            ],
        )
        .unwrap_err();
        assert_eq!(err.code, "undeclared_effect");

        // Transitive forbidden effect (e.g. interrupt forbids Sleep)
        let err = check_effects(
            &snap,
            &[
                FunctionEffects {
                    function: leaf_id.clone(),
                    effects: vec![EffectKind::Sleep],
                    forbids: vec![],
                    params_ownership: vec![],
                },
                FunctionEffects {
                    function: mid_id.clone(),
                    effects: vec![EffectKind::Sleep],
                    forbids: vec![],
                    params_ownership: vec![],
                },
                FunctionEffects {
                    function: isr_id.clone(),
                    effects: vec![],
                    forbids: vec![EffectKind::Sleep],
                    params_ownership: vec![],
                },
            ],
        )
        .unwrap_err();
        assert_eq!(err.code, "forbidden_effect");

        // Borrow aliasing: passing `v` to both BorrowMut and BorrowShared fails
        let err = check_effects(
            &snap,
            &[FunctionEffects {
                function: mid_id.clone(),
                effects: vec![],
                forbids: vec![],
                params_ownership: vec![
                    ("a".into(), OwnershipMode::BorrowMut),
                    ("b".into(), OwnershipMode::BorrowShared),
                ],
            }],
        )
        .unwrap_err();
        assert_eq!(err.code, "borrow_alias");

        // Two BorrowMut fails
        let err = check_effects(
            &snap,
            &[FunctionEffects {
                function: mid_id,
                effects: vec![],
                forbids: vec![],
                params_ownership: vec![
                    ("a".into(), OwnershipMode::BorrowMut),
                    ("b".into(), OwnershipMode::BorrowMut),
                ],
            }],
        )
        .unwrap_err();
        assert_eq!(err.code, "borrow_alias");
    }
}
