//! Bounded exploratory execution of validated scalar and L1 programs.
use crate::{
    Binding, Expr, FieldInit, Function, L1Type, MatchArm, Op, Pred, Primitive, Snapshot, Stmt,
    TypeDef, TypeRef, MAX_LOOP_ITERS,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const MAX_STEPS: u64 = 1_000_000;
pub const MAX_ACTIVE_CALLS: usize = 1_024;
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    Int {
        ty: Primitive,
        #[serde(
            serialize_with = "serialize_decimal",
            deserialize_with = "deserialize_decimal"
        )]
        value: i128,
    },
    Bool(bool),
    Unit,
    Array(Vec<Value>),
    Record {
        ty: String,
        fields: Vec<(String, Value)>,
    },
    Variant {
        ty: String,
        variant: String,
        payload: Option<Box<Value>>,
    },
}

fn serialize_decimal<S: Serializer>(value: &i128, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}

fn deserialize_decimal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i128, D::Error> {
    let text = String::deserialize(deserializer)?;
    text.parse::<i128>().map_err(serde::de::Error::custom)
}

impl Value {
    fn primitive(&self) -> Option<Primitive> {
        match self {
            Self::Int { ty, .. } => Some(*ty),
            Self::Bool(_) => Some(Primitive::Bool),
            Self::Unit => Some(Primitive::Unit),
            Self::Array(_) | Self::Record { .. } | Self::Variant { .. } => None,
        }
    }

    fn valid(&self) -> bool {
        let mut stack = vec![self];
        while let Some(val) = stack.pop() {
            match val {
                Self::Int { ty, value } => {
                    if !fits(*ty, *value) {
                        return false;
                    }
                }
                Self::Bool(_) | Self::Unit => {}
                Self::Array(items) => {
                    for item in items {
                        stack.push(item);
                    }
                }
                Self::Record { fields, .. } => {
                    for (_, fval) in fields {
                        stack.push(fval);
                    }
                }
                Self::Variant {
                    payload: Some(payload),
                    ..
                } => stack.push(payload),
                Self::Variant { payload: None, .. } => {}
            }
        }
        true
    }

    fn boolean(&self) -> bool {
        let Self::Bool(value) = self else {
            unreachable!("validated boolean expression")
        };
        *value
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Execution {
    pub value: Value,
    pub steps: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fault {
    pub code: String,
    pub function: String,
    pub steps: u64,
    pub message: String,
}

pub fn execute(
    snapshot: &Snapshot,
    function: &str,
    args: &[Value],
    budget: u64,
) -> Result<Execution, Fault> {
    execute_with_deadline(snapshot, function, args, budget, Instant::now() + DEADLINE)
}

fn execute_with_deadline(
    snapshot: &Snapshot,
    function: &str,
    args: &[Value],
    budget: u64,
    deadline: Instant,
) -> Result<Execution, Fault> {
    let mut evaluator = Evaluator {
        snapshot,
        steps: 0,
        budget: budget.min(MAX_STEPS),
        deadline,
        frames: Vec::new(),
        tasks: Vec::new(),
        values: Vec::new(),
    };
    let target = evaluator.function(function)?;
    // External arity and parameter validation occur on the borrowed slice,
    // so arbitrarily large invalid arguments are never cloned.
    evaluator.enter(target, args)?;
    evaluator.run()
}

struct Frame<'a> {
    function: &'a Function,
    locals: BTreeMap<&'a str, Value>,
}

enum Task<'a> {
    Statement(usize),
    Store(&'a Binding, usize),
    Return,
    Expr(&'a Expr),
    BinaryLeft(Op, &'a Expr),
    BinaryRight(Op, Value),
    Select(&'a Expr, &'a Expr),
    Convert(Primitive),
    CallArgs {
        function: &'a str,
        args: &'a [Expr],
        next: usize,
        start: usize,
    },
    CollectArray {
        items: &'a [Expr],
        next: usize,
        start: usize,
    },
    IndexEval(&'a Expr),
    IndexFinish(Value),
    CollectRecord {
        ty: &'a str,
        fields: &'a [FieldInit],
        next: usize,
        start: usize,
    },
    ExtractField(&'a str),
    MakeVariant(&'a str, &'a str),
    MatchScrutinee(&'a [MatchArm]),
    RemoveLocal(&'a str),
    ForStart(usize),
    ForEnd {
        stmt_idx: usize,
        idx_ty: Primitive,
        start: i128,
    },
    ForInit {
        stmt_idx: usize,
        idx_ty: Primitive,
        start: i128,
        end: i128,
    },
    ForStepDone {
        stmt_idx: usize,
        idx_ty: Primitive,
        current: i128,
        end: i128,
    },
}

struct Evaluator<'a> {
    snapshot: &'a Snapshot,
    frames: Vec<Frame<'a>>,
    tasks: Vec<Task<'a>>,
    values: Vec<Value>,
    steps: u64,
    budget: u64,
    deadline: Instant,
}

impl<'a> Evaluator<'a> {
    fn fault(&self, function: &str, code: &str, message: impl Into<String>) -> Fault {
        Fault {
            code: code.into(),
            function: function.into(),
            steps: self.steps,
            message: message.into(),
        }
    }

    fn current(&self) -> &'a Function {
        self.frames.last().expect("evaluation frame").function
    }

    fn function(&self, id: &str) -> Result<&'a Function, Fault> {
        let functions = &self.snapshot.program().functions;
        let index = functions
            .binary_search_by(|function| function.id.as_str().cmp(id))
            .map_err(|_| self.fault(id, "unknown_function", "unknown function ID"))?;
        Ok(&functions[index])
    }

    fn ty(&self, id: &str) -> &'a TypeDef {
        let types = &self.snapshot.program().types;
        let index = types
            .binary_search_by(|ty| ty.id.as_str().cmp(id))
            .expect("resolved type");
        &types[index]
    }

    fn time(&self, function: &str) -> Result<(), Fault> {
        if Instant::now() >= self.deadline {
            return Err(self.fault(function, "timeout", "execution exceeded its wall deadline"));
        }
        Ok(())
    }

    fn charge(&mut self, function: &str) -> Result<(), Fault> {
        if self.steps == self.budget {
            return Err(self.fault(function, "budget", "execution step budget exhausted"));
        }
        self.time(function)?;
        self.steps += 1;
        Ok(())
    }

    fn validate_value(&self, function: &str, ty: &TypeRef, value: &Value) -> Result<(), Fault> {
        self.time(function)?;
        if !value.valid() {
            return Err(self.fault(
                function,
                "invalid_value",
                "value is not representable by its primitive tag",
            ));
        }
        let mut stack = vec![(ty, value)];
        while let Some((cur_ty, cur_val)) = stack.pop() {
            self.time(function)?;
            match cur_ty {
                TypeRef::Primitive(expected) => {
                    if cur_val.primitive() != Some(*expected) {
                        return Err(self.fault(
                            function,
                            "type_mismatch",
                            format!("expected {expected:?}, found {cur_val:?}"),
                        ));
                    }
                }
                TypeRef::Named(id) => {
                    let td = self.ty(id);
                    if let Some(l1) = &td.l1 {
                        match (l1, cur_val) {
                            (L1Type::Array { elem, len }, Value::Array(items)) => {
                                if items.len() != *len {
                                    return Err(self.fault(
                                        function,
                                        "type_mismatch",
                                        format!(
                                            "expected array length {len}, found {}",
                                            items.len()
                                        ),
                                    ));
                                }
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
                            ) if val_ty == id && val_fields.len() == def_fields.len() => {
                                for fdef in def_fields {
                                    let Some((_, fval)) =
                                        val_fields.iter().find(|(fname, _)| fname == &fdef.name)
                                    else {
                                        return Err(self.fault(
                                            function,
                                            "type_mismatch",
                                            format!("missing field {} in record {id}", fdef.name),
                                        ));
                                    };
                                    stack.push((&fdef.ty, fval));
                                }
                            }
                            (
                                L1Type::Enum { variants },
                                Value::Variant {
                                    ty: val_ty,
                                    variant,
                                    payload,
                                },
                            ) if val_ty == id => {
                                let Some(vdef) = variants.iter().find(|v| &v.name == variant)
                                else {
                                    return Err(self.fault(
                                        function,
                                        "type_mismatch",
                                        format!("unknown variant {variant} for enum {id}"),
                                    ));
                                };
                                match (&vdef.payload, payload) {
                                    (Some(pt), Some(pv)) => stack.push((pt, pv)),
                                    (None, None) => {}
                                    _ => {
                                        return Err(self.fault(
                                            function,
                                            "type_mismatch",
                                            format!("payload mismatch for variant {variant}"),
                                        ));
                                    }
                                }
                            }
                            _ => {
                                return Err(self.fault(
                                    function,
                                    "type_mismatch",
                                    format!("expected L1 type {id}"),
                                ));
                            }
                        }
                    } else {
                        if cur_val.primitive() != Some(td.repr) {
                            return Err(self.fault(
                                function,
                                "type_mismatch",
                                format!("expected {:?}, found {cur_val:?}", td.repr),
                            ));
                        }
                        if let Some(bounds) = &td.bounds {
                            let Value::Int { value: n, .. } = cur_val else {
                                unreachable!("validated refined integer")
                            };
                            let min = bounds.min.parse::<i128>().expect("validated bound");
                            let max = bounds.max.parse::<i128>().expect("validated bound");
                            if !(min..=max).contains(n) {
                                return Err(self.fault(
                                    function,
                                    "refinement",
                                    format!("value {n} outside interval {min} through {max}"),
                                ));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn enter(&mut self, function: &'a Function, args: &[Value]) -> Result<(), Fault> {
        if self.frames.len() == MAX_ACTIVE_CALLS {
            return Err(self.fault(&function.id, "call_depth", "active call limit exceeded"));
        }
        self.charge(&function.id)?;
        if args.len() != function.params.len() {
            return Err(self.fault(
                &function.id,
                "arity",
                format!(
                    "expected {} arguments, found {}",
                    function.params.len(),
                    args.len()
                ),
            ));
        }
        let mut locals = BTreeMap::new();
        for (binding, value) in function.params.iter().zip(args) {
            self.validate_value(&function.id, &binding.ty, value)?;
            locals.insert(binding.id.as_str(), value.clone());
        }
        self.frames.push(Frame { function, locals });
        self.tasks.push(Task::Statement(0));
        Ok(())
    }

    fn check_invariant(&self, function: &str, invariant: Option<&Pred>) -> Result<(), Fault> {
        let Some(inv) = invariant else {
            return Ok(());
        };
        let frame = self.frames.last().expect("evaluation frame");
        match crate::verify::eval_pred_with_locals(inv, &frame.locals) {
            Ok(Value::Bool(true)) => Ok(()),
            Ok(Value::Bool(false)) => {
                Err(self.fault(function, "invariant", "loop invariant evaluated to false"))
            }
            Ok(_) => unreachable!("validated boolean invariant"),
            Err(msg) => Err(self.fault(
                function,
                "invariant",
                format!("loop invariant faulted: {msg}"),
            )),
        }
    }

    fn pop_value(&mut self) -> Value {
        self.values.pop().expect("evaluated value")
    }

    fn run(mut self) -> Result<Execution, Fault> {
        // Each continuation schedules only the next required argument or
        // statement. Call frames and continuations live on the heap; no
        // recursion, task list proportional to a whole body, or eager args.
        while let Some(task) = self.tasks.pop() {
            let function = self.current();
            match task {
                Task::Statement(index) => {
                    self.charge(&function.id)?;
                    match &function.body[index] {
                        Stmt::Let { binding, value } => {
                            self.tasks.push(Task::Store(binding, index + 1));
                            self.tasks.push(Task::Expr(value));
                        }
                        Stmt::ForRange { start, .. } => {
                            self.tasks.push(Task::ForStart(index));
                            self.tasks.push(Task::Expr(start));
                        }
                        Stmt::Return(value) => {
                            self.tasks.push(Task::Return);
                            self.tasks.push(Task::Expr(value));
                        }
                    }
                }
                Task::Store(binding, next) => {
                    let value = self.pop_value();
                    self.validate_value(&function.id, &binding.ty, &value)?;
                    self.frames
                        .last_mut()
                        .expect("evaluation frame")
                        .locals
                        .insert(&binding.id, value);
                    self.tasks.push(Task::Statement(next));
                }
                Task::Return => {
                    let value = self.pop_value();
                    self.validate_value(&function.id, &function.result, &value)?;
                    self.frames.pop().expect("evaluation frame");
                    if self.frames.is_empty() {
                        return Ok(Execution {
                            value,
                            steps: self.steps,
                        });
                    }
                    self.values.push(value);
                }
                Task::Expr(expr) => {
                    self.charge(&function.id)?;
                    self.expression(expr);
                }
                Task::BinaryLeft(op, right) => {
                    self.time(&function.id)?;
                    let left = self.pop_value();
                    if (op == Op::And && !left.boolean()) || (op == Op::Or && left.boolean()) {
                        self.values.push(left);
                    } else {
                        self.tasks.push(Task::BinaryRight(op, left));
                        self.tasks.push(Task::Expr(right));
                    }
                }
                Task::BinaryRight(op, left) => {
                    self.time(&function.id)?;
                    let right = self.pop_value();
                    let value = self.binary(&function.id, op, left, right)?;
                    self.values.push(value);
                }
                Task::Select(then_branch, else_branch) => {
                    self.time(&function.id)?;
                    let condition = self.pop_value();
                    self.tasks.push(Task::Expr(if condition.boolean() {
                        then_branch
                    } else {
                        else_branch
                    }));
                }
                Task::Convert(ty) => {
                    self.time(&function.id)?;
                    let Value::Int { value, .. } = self.pop_value() else {
                        unreachable!("validated integer expression")
                    };
                    if !fits(ty, value) {
                        return Err(self.fault(
                            &function.id,
                            "conversion",
                            "integer conversion is out of range",
                        ));
                    }
                    self.values.push(Value::Int { ty, value });
                }
                Task::CallArgs {
                    function: target,
                    args,
                    next,
                    start,
                } => {
                    self.time(&function.id)?;
                    if let Some(arg) = args.get(next) {
                        self.tasks.push(Task::CallArgs {
                            function: target,
                            args,
                            next: next + 1,
                            start,
                        });
                        self.tasks.push(Task::Expr(arg));
                    } else {
                        let target = self.function(target)?;
                        let values = self.values.split_off(start);
                        self.enter(target, &values)?;
                    }
                }
                Task::CollectArray { items, next, start } => {
                    self.time(&function.id)?;
                    if let Some(item) = items.get(next) {
                        self.tasks.push(Task::CollectArray {
                            items,
                            next: next + 1,
                            start,
                        });
                        self.tasks.push(Task::Expr(item));
                    } else {
                        let values = self.values.split_off(start);
                        self.values.push(Value::Array(values));
                    }
                }
                Task::IndexEval(index_expr) => {
                    self.time(&function.id)?;
                    let arr = self.pop_value();
                    self.tasks.push(Task::IndexFinish(arr));
                    self.tasks.push(Task::Expr(index_expr));
                }
                Task::IndexFinish(arr) => {
                    self.time(&function.id)?;
                    let idx_val = self.pop_value();
                    let Value::Int { value: idx, .. } = idx_val else {
                        unreachable!("validated integer index")
                    };
                    let Value::Array(items) = arr else {
                        unreachable!("validated array expression")
                    };
                    if idx < 0
                        || u128::try_from(idx)
                            .ok()
                            .map_or(true, |u| u >= items.len() as u128)
                    {
                        return Err(self.fault(
                            &function.id,
                            "out_of_bounds",
                            format!("array index {idx} out of bounds 0..{}", items.len()),
                        ));
                    }
                    self.values.push(items[idx as usize].clone());
                }
                Task::CollectRecord {
                    ty,
                    fields,
                    next,
                    start,
                } => {
                    self.time(&function.id)?;
                    if let Some(init) = fields.get(next) {
                        self.tasks.push(Task::CollectRecord {
                            ty,
                            fields,
                            next: next + 1,
                            start,
                        });
                        self.tasks.push(Task::Expr(&init.value));
                    } else {
                        let values = self.values.split_off(start);
                        let by_name: BTreeMap<&str, Value> = fields
                            .iter()
                            .zip(values)
                            .map(|(init, v)| (init.field.as_str(), v))
                            .collect();
                        let def = self.ty(ty);
                        let Some(L1Type::Record { fields: def_fields }) = &def.l1 else {
                            unreachable!("validated record type")
                        };
                        let ordered = def_fields
                            .iter()
                            .map(|f| (f.name.clone(), by_name[f.name.as_str()].clone()))
                            .collect();
                        self.values.push(Value::Record {
                            ty: ty.to_string(),
                            fields: ordered,
                        });
                    }
                }
                Task::ExtractField(field) => {
                    self.time(&function.id)?;
                    let Value::Record { fields, .. } = self.pop_value() else {
                        unreachable!("validated record expression")
                    };
                    let val = fields
                        .into_iter()
                        .find_map(|(k, v)| (k == field).then_some(v))
                        .expect("validated record field");
                    self.values.push(val);
                }
                Task::MakeVariant(ty, variant) => {
                    self.time(&function.id)?;
                    let payload = self.pop_value();
                    self.values.push(Value::Variant {
                        ty: ty.to_string(),
                        variant: variant.to_string(),
                        payload: Some(Box::new(payload)),
                    });
                }
                Task::MatchScrutinee(arms) => {
                    self.time(&function.id)?;
                    let Value::Variant {
                        variant, payload, ..
                    } = self.pop_value()
                    else {
                        unreachable!("validated enum scrutinee")
                    };
                    let arm = arms
                        .iter()
                        .find(|a| a.variant == variant)
                        .expect("exhaustive match arm");
                    if let (Some(binding), Some(payload_val)) = (&arm.binding, payload) {
                        self.frames
                            .last_mut()
                            .expect("evaluation frame")
                            .locals
                            .insert(binding.id.as_str(), *payload_val);
                        self.tasks.push(Task::RemoveLocal(&binding.id));
                    }
                    self.tasks.push(Task::Expr(&arm.body));
                }
                Task::RemoveLocal(id) => {
                    self.frames
                        .last_mut()
                        .expect("evaluation frame")
                        .locals
                        .remove(id);
                }
                Task::ForStart(stmt_idx) => {
                    self.time(&function.id)?;
                    let start_val = self.pop_value();
                    let Stmt::ForRange { index, end, .. } = &function.body[stmt_idx] else {
                        unreachable!("for_range statement")
                    };
                    self.validate_value(&function.id, &index.ty, &start_val)?;
                    let Value::Int {
                        ty: idx_ty,
                        value: start,
                    } = start_val
                    else {
                        unreachable!("validated integer index")
                    };
                    self.tasks.push(Task::ForEnd {
                        stmt_idx,
                        idx_ty,
                        start,
                    });
                    self.tasks.push(Task::Expr(end));
                }
                Task::ForEnd {
                    stmt_idx,
                    idx_ty,
                    start,
                } => {
                    self.time(&function.id)?;
                    let end_val = self.pop_value();
                    let Stmt::ForRange { index, init, .. } = &function.body[stmt_idx] else {
                        unreachable!("for_range statement")
                    };
                    self.validate_value(&function.id, &index.ty, &end_val)?;
                    let Value::Int { value: end, .. } = end_val else {
                        unreachable!("validated integer end")
                    };
                    if start > end
                        || end
                            .checked_sub(start)
                            .map_or(true, |d| d > i128::from(MAX_LOOP_ITERS))
                    {
                        return Err(self.fault(
                            &function.id,
                            "loop_limit",
                            format!("loop range {start}..{end} exceeds 0..={MAX_LOOP_ITERS}"),
                        ));
                    }
                    self.tasks.push(Task::ForInit {
                        stmt_idx,
                        idx_ty,
                        start,
                        end,
                    });
                    self.tasks.push(Task::Expr(init));
                }
                Task::ForInit {
                    stmt_idx,
                    idx_ty,
                    start,
                    end,
                } => {
                    self.time(&function.id)?;
                    let init_val = self.pop_value();
                    let Stmt::ForRange {
                        index,
                        acc,
                        invariant,
                        step,
                        ..
                    } = &function.body[stmt_idx]
                    else {
                        unreachable!("for_range statement")
                    };
                    self.validate_value(&function.id, &acc.ty, &init_val)?;
                    {
                        let locals = &mut self.frames.last_mut().expect("evaluation frame").locals;
                        locals.insert(
                            &index.id,
                            Value::Int {
                                ty: idx_ty,
                                value: start,
                            },
                        );
                        locals.insert(&acc.id, init_val);
                    }
                    self.check_invariant(&function.id, invariant.as_ref())?;
                    if start < end {
                        self.charge(&function.id)?;
                        self.tasks.push(Task::ForStepDone {
                            stmt_idx,
                            idx_ty,
                            current: start,
                            end,
                        });
                        self.tasks.push(Task::Expr(step));
                    } else {
                        self.frames
                            .last_mut()
                            .expect("evaluation frame")
                            .locals
                            .remove(index.id.as_str());
                        self.tasks.push(Task::Statement(stmt_idx + 1));
                    }
                }
                Task::ForStepDone {
                    stmt_idx,
                    idx_ty,
                    current,
                    end,
                } => {
                    self.time(&function.id)?;
                    let next_acc = self.pop_value();
                    let Stmt::ForRange {
                        index,
                        acc,
                        invariant,
                        step,
                        ..
                    } = &function.body[stmt_idx]
                    else {
                        unreachable!("for_range statement")
                    };
                    self.validate_value(&function.id, &acc.ty, &next_acc)?;
                    let next_idx = current + 1;
                    {
                        let locals = &mut self.frames.last_mut().expect("evaluation frame").locals;
                        locals.insert(
                            &index.id,
                            Value::Int {
                                ty: idx_ty,
                                value: next_idx,
                            },
                        );
                        locals.insert(&acc.id, next_acc);
                    }
                    self.check_invariant(&function.id, invariant.as_ref())?;
                    if next_idx < end {
                        self.charge(&function.id)?;
                        self.tasks.push(Task::ForStepDone {
                            stmt_idx,
                            idx_ty,
                            current: next_idx,
                            end,
                        });
                        self.tasks.push(Task::Expr(step));
                    } else {
                        self.frames
                            .last_mut()
                            .expect("evaluation frame")
                            .locals
                            .remove(index.id.as_str());
                        self.tasks.push(Task::Statement(stmt_idx + 1));
                    }
                }
            }
        }
        unreachable!("validated function returns")
    }

    fn expression(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Read(id) => {
                let value =
                    self.frames.last().expect("evaluation frame").locals[id.as_str()].clone();
                self.values.push(value);
            }
            Expr::Int { ty, value } => self.values.push(Value::Int {
                ty: *ty,
                value: value.parse().expect("validated integer"),
            }),
            Expr::Bool(value) => self.values.push(Value::Bool(*value)),
            Expr::Unit => self.values.push(Value::Unit),
            Expr::Binary { op, left, right } => {
                self.tasks.push(Task::BinaryLeft(*op, right));
                self.tasks.push(Task::Expr(left));
            }
            Expr::Call { function, args } => {
                self.tasks.push(Task::CallArgs {
                    function,
                    args,
                    next: 0,
                    start: self.values.len(),
                });
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.tasks.push(Task::Select(then_branch, else_branch));
                self.tasks.push(Task::Expr(condition));
            }
            Expr::Widen { ty, value } | Expr::Convert { ty, value } => {
                self.tasks.push(Task::Convert(*ty));
                self.tasks.push(Task::Expr(value));
            }
            Expr::ArrayLit { items, .. } => {
                self.tasks.push(Task::CollectArray {
                    items,
                    next: 0,
                    start: self.values.len(),
                });
            }
            Expr::Index { array, index } => {
                self.tasks.push(Task::IndexEval(index));
                self.tasks.push(Task::Expr(array));
            }
            Expr::RecordLit { ty, fields } => {
                self.tasks.push(Task::CollectRecord {
                    ty,
                    fields,
                    next: 0,
                    start: self.values.len(),
                });
            }
            Expr::Field { record, field } => {
                self.tasks.push(Task::ExtractField(field));
                self.tasks.push(Task::Expr(record));
            }
            Expr::Variant {
                ty,
                variant,
                payload: Some(payload),
            } => {
                self.tasks.push(Task::MakeVariant(ty, variant));
                self.tasks.push(Task::Expr(payload));
            }
            Expr::Variant {
                ty,
                variant,
                payload: None,
            } => {
                self.values.push(Value::Variant {
                    ty: ty.clone(),
                    variant: variant.clone(),
                    payload: None,
                });
            }
            Expr::Match { scrutinee, arms } => {
                self.tasks.push(Task::MatchScrutinee(arms));
                self.tasks.push(Task::Expr(scrutinee));
            }
        }
    }

    fn binary(&self, function: &str, op: Op, left: Value, right: Value) -> Result<Value, Fault> {
        match op {
            Op::Eq => return Ok(Value::Bool(left == right)),
            // Left-hand short-circuit cases have already returned. In either
            // remaining boolean case, the right operand determines the value.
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
            return Err(self.fault(function, "division_by_zero", "integer division by zero"));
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
            _ => Err(self.fault(
                function,
                "overflow",
                "checked arithmetic exceeded the integer domain",
            )),
        }
    }
}

pub(crate) fn fits(ty: Primitive, value: i128) -> bool {
    ty.integer_bounds()
        .is_some_and(|(min, max)| (min..=max).contains(&value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;

    #[test]
    fn expired_deadline_is_deterministic() {
        let snapshot = import_source("module m; fn f() -> unit { return (); }", None).unwrap();
        let function = snapshot.resolve("m", "f").unwrap();
        let fault =
            execute_with_deadline(&snapshot, function, &[], 100, Instant::now()).unwrap_err();
        assert_eq!(fault.code, "timeout");
        assert_eq!(fault.steps, 0);
        assert_eq!(fault.function, function);
    }

    #[test]
    fn large_unsigned_product_reports_overflow() {
        let snapshot =
            import_source("module m; fn f(x: u64) -> u64 { return x * x; }", None).unwrap();
        let function = snapshot.resolve("m", "f").unwrap();
        let args = [Value::Int {
            ty: Primitive::U64,
            value: i128::from(u64::MAX),
        }];
        let fault = execute(&snapshot, function, &args, 100).unwrap_err();
        assert_eq!(fault.code, "overflow");
        assert_eq!(fault.steps, 5);
    }

    #[test]
    fn l1_execution_faults_and_honest_verifier_unknown_guard() {
        let src = "module pkt;
type Header = record { magic: u16, len: u8 };
type Window = array<u16, 4>;
type Result = enum { Ok(u16), Err(u8) };

fn inspect(flag: bool, win: Window) -> Result {
    let hdr: Header = Header { magic: 42u16, len: 4u8 };
    return if flag {
        Result::Ok(hdr.magic + win[3u32])
    } else {
        Result::Err(hdr.len)
    };
}

fn eval_res(flag: bool) -> u16 {
    let w: Window = [10u16, 20u16, 30u16, 40u16];
    let r: Result = inspect(flag, w);
    return match r {
        Ok(v) => v,
        Err(e) => widen<u16>(e)
    };
}

fn sum_window(win: Window) -> u32 {
    for i: u32 in 0u32..4u32 acc total: u32 = 0u32 invariant total <= 262140u32 {
        total + widen<u32>(win[i])
    }
    return total;
}

fn oob(win: Window, idx: u32) -> u16 {
    return win[idx];
}

fn bad_inv(limit: u32) -> u32 {
    for i: u32 in 0u32..limit acc total: u32 = 0u32 invariant total < 5u32 {
        total + i
    }
    return total;
}

fn caller_using_l1() -> u32 {
    return bad_inv(2u32);
}";
        let snap = import_source(src, None).unwrap();

        let eval_id = snap.resolve("pkt", "eval_res").unwrap();
        let t_exec = execute(&snap, eval_id, &[Value::Bool(true)], MAX_STEPS).unwrap();
        assert_eq!(
            t_exec.value,
            Value::Int {
                ty: Primitive::U16,
                value: 82
            }
        );
        let f_exec = execute(&snap, eval_id, &[Value::Bool(false)], MAX_STEPS).unwrap();
        assert_eq!(
            f_exec.value,
            Value::Int {
                ty: Primitive::U16,
                value: 4
            }
        );

        let sum_id = snap.resolve("pkt", "sum_window").unwrap();
        let win_val = Value::Array(
            [10, 20, 30, 40]
                .into_iter()
                .map(|v| Value::Int {
                    ty: Primitive::U16,
                    value: v,
                })
                .collect(),
        );
        let sum_exec = execute(&snap, sum_id, &[win_val.clone()], MAX_STEPS).unwrap();
        assert_eq!(
            sum_exec.value,
            Value::Int {
                ty: Primitive::U32,
                value: 100
            }
        );

        // out_of_bounds fault
        let oob_id = snap.resolve("pkt", "oob").unwrap();
        let oob_fault = execute(
            &snap,
            oob_id,
            &[
                win_val,
                Value::Int {
                    ty: Primitive::U32,
                    value: 4,
                },
            ],
            MAX_STEPS,
        )
        .unwrap_err();
        assert_eq!(oob_fault.code, "out_of_bounds");

        // loop_limit fault when end - start > MAX_LOOP_ITERS
        let inv_id = snap.resolve("pkt", "bad_inv").unwrap();
        let limit_fault = execute(
            &snap,
            inv_id,
            &[Value::Int {
                ty: Primitive::U32,
                value: 1025,
            }],
            MAX_STEPS,
        )
        .unwrap_err();
        assert_eq!(limit_fault.code, "loop_limit");

        // invariant fault when invariant fails on step (0 + 0 + 1 + 2 + 3 = 6 >= 5)
        let inv_fault = execute(
            &snap,
            inv_id,
            &[Value::Int {
                ty: Primitive::U32,
                value: 5,
            }],
            MAX_STEPS,
        )
        .unwrap_err();
        assert_eq!(inv_fault.code, "invariant");

        // Verifier returns honest Status::Unknown for L1 functions and callers of L1 callees
        let report = crate::verify_function(
            &snap,
            sum_id,
            &crate::VerifyOptions {
                solver: crate::SolverOption::BuiltInOnly,
                ..crate::VerifyOptions::default()
            },
        )
        .unwrap();
        assert!(report
            .obligations
            .iter()
            .all(|o| o.status == crate::Status::Unknown));

        let caller_id = snap.resolve("pkt", "caller_using_l1").unwrap();
        let caller_report =
            crate::verify_function(&snap, caller_id, &crate::VerifyOptions::default()).unwrap();
        assert!(caller_report
            .obligations
            .iter()
            .all(|o| o.status == crate::Status::Unknown));

        // emit_smt2 rejects L1 functions cleanly with unsupported
        let smt_err = crate::emit_smt2(&snap, sum_id, &format!("{sum_id}:safety")).unwrap_err();
        assert_eq!(smt_err.code, "unsupported");
    }
}
