//! Bounded exploratory execution of validated scalar programs.
use crate::{Binding, Expr, Function, Op, Primitive, Snapshot, Stmt, TypeDef, TypeRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const MAX_STEPS: u64 = 1_000_000;
pub const MAX_ACTIVE_CALLS: usize = 1_024;
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
}

fn serialize_decimal<S: Serializer>(value: &i128, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}

fn deserialize_decimal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i128, D::Error> {
    let text = String::deserialize(deserializer)?;
    text.parse::<i128>().map_err(serde::de::Error::custom)
}

impl Value {
    fn primitive(self) -> Primitive {
        match self {
            Self::Int { ty, .. } => ty,
            Self::Bool(_) => Primitive::Bool,
            Self::Unit => Primitive::Unit,
        }
    }

    fn valid(self) -> bool {
        match self {
            Self::Int { ty, value } => fits(ty, value),
            Self::Bool(_) | Self::Unit => true,
        }
    }

    fn boolean(self) -> bool {
        let Self::Bool(value) = self else {
            unreachable!("validated boolean expression")
        };
        value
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

    fn validate_value(&self, function: &str, ty: &TypeRef, value: Value) -> Result<(), Fault> {
        self.time(function)?;
        if !value.valid() {
            return Err(self.fault(
                function,
                "invalid_value",
                "value is not representable by its primitive tag",
            ));
        }
        let (expected, bounds) = match ty {
            TypeRef::Primitive(primitive) => (*primitive, None),
            TypeRef::Named(id) => {
                let ty = self.ty(id);
                (ty.repr, ty.bounds.as_ref())
            }
        };
        if value.primitive() != expected {
            return Err(self.fault(
                function,
                "type_mismatch",
                format!("expected {expected:?}, found {:?}", value.primitive()),
            ));
        }
        if let Some(bounds) = bounds {
            let Value::Int { value, .. } = value else {
                unreachable!("validated refined integer")
            };
            let min = bounds.min.parse::<i128>().expect("validated bound");
            let max = bounds.max.parse::<i128>().expect("validated bound");
            if !(min..=max).contains(&value) {
                return Err(self.fault(
                    function,
                    "refinement",
                    format!("value {value} outside interval {min} through {max}"),
                ));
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
        for (binding, &value) in function.params.iter().zip(args) {
            self.validate_value(&function.id, &binding.ty, value)?;
            locals.insert(binding.id.as_str(), value);
        }
        self.frames.push(Frame { function, locals });
        self.tasks.push(Task::Statement(0));
        Ok(())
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
                        Stmt::Return(value) => {
                            self.tasks.push(Task::Return);
                            self.tasks.push(Task::Expr(value));
                        }
                    }
                }
                Task::Store(binding, next) => {
                    let value = self.pop_value();
                    self.validate_value(&function.id, &binding.ty, value)?;
                    self.frames
                        .last_mut()
                        .expect("evaluation frame")
                        .locals
                        .insert(&binding.id, value);
                    self.tasks.push(Task::Statement(next));
                }
                Task::Return => {
                    let value = self.pop_value();
                    self.validate_value(&function.id, &function.result, value)?;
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
            }
        }
        unreachable!("validated function returns")
    }

    fn expression(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Read(id) => {
                let value = self.frames.last().expect("evaluation frame").locals[id.as_str()];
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
}
