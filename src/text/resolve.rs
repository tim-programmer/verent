use super::{
    identity::{Identities, Kind},
    parser,
};
use crate::{
    Binding, Diagnostic, Expr, Function, Module, Op, Pred, Primitive, Program, Stmt, TypeDef,
    TypeRef,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
enum Member {
    Type(String, Primitive),
    Function(String),
}

struct Signature {
    params: Vec<Primitive>,
    result: Primitive,
}

struct Context {
    modules: BTreeMap<String, String>,
    imports: BTreeMap<String, BTreeSet<String>>,
    members: BTreeMap<(String, String), Member>,
    signatures: BTreeMap<String, Signature>,
}

fn error(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, "/source", message, None)
}

impl Context {
    fn module(&self, name: &str) -> Result<&str, Diagnostic> {
        self.modules
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| error("unknown_reference", format!("unknown module {name}")))
    }

    fn member(&self, current: &str, name: &parser::Qualified) -> Result<&Member, Diagnostic> {
        let module = match &name.module {
            Some(module) => self.module(module)?,
            None => current,
        };
        if module != current && !self.imports[current].contains(module) {
            return Err(error(
                "inaccessible_reference",
                format!(
                    "module {} is not directly imported",
                    name.module.as_deref().unwrap_or(module)
                ),
            ));
        }
        self.members
            .get(&(module.into(), name.member.clone()))
            .ok_or_else(|| {
                error(
                    "unknown_reference",
                    format!("unknown member {}", name.member),
                )
            })
    }

    fn ty(&self, current: &str, ty: &parser::Type) -> Result<(TypeRef, Primitive), Diagnostic> {
        match ty {
            parser::Type::Primitive(primitive) => Ok((TypeRef::Primitive(*primitive), *primitive)),
            parser::Type::Named(name) => match self.member(current, name)? {
                Member::Type(id, primitive) => Ok((TypeRef::Named(id.clone()), *primitive)),
                Member::Function(_) => Err(error(
                    "wrong_kind",
                    format!("{} is not a type", name.member),
                )),
            },
        }
    }

    fn binding(
        &self,
        identities: &Identities,
        function: &Function,
        kind: Kind,
        raw: &parser::Binding,
    ) -> Result<(Binding, Primitive), Diagnostic> {
        let (ty, primitive) = self.ty(&function.module, &raw.ty)?;
        Ok((
            Binding {
                id: identities.get(&function.id, kind, &raw.name).into(),
                name: raw.name.clone(),
                ty,
            },
            primitive,
        ))
    }
}

pub(super) fn resolve(
    modules: Vec<parser::Module>,
    identities: Identities,
) -> Result<Program, Diagnostic> {
    let mut program = Program {
        schema: 1,
        modules: Vec::new(),
        types: Vec::new(),
        functions: Vec::new(),
    };
    let mut context = Context {
        modules: modules
            .iter()
            .map(|module| {
                (
                    module.name.clone(),
                    identities.get("", Kind::Module, &module.name).into(),
                )
            })
            .collect(),
        imports: BTreeMap::new(),
        members: BTreeMap::new(),
        signatures: BTreeMap::new(),
    };
    for module in &modules {
        let id = context.module(&module.name)?.to_owned();
        let imports = module
            .imports
            .iter()
            .map(|name| context.module(name).map(str::to_owned))
            .collect::<Result<Vec<_>, _>>()?;
        context
            .imports
            .insert(id.clone(), imports.iter().cloned().collect());
        program.modules.push(Module {
            schema: 1,
            id: id.clone(),
            name: module.name.clone(),
            imports,
        });
        for ty in &module.types {
            let type_id = identities.get(&id, Kind::Type, &ty.name).to_owned();
            context.members.insert(
                (id.clone(), ty.name.clone()),
                Member::Type(type_id.clone(), ty.repr),
            );
            program.types.push(TypeDef {
                schema: if ty.bounds.is_some() { 2 } else { 1 },
                id: type_id,
                module: id.clone(),
                name: ty.name.clone(),
                repr: ty.repr,
                bounds: ty.bounds.clone(),
            });
        }
        for function in &module.functions {
            context.members.insert(
                (id.clone(), function.name.clone()),
                Member::Function(identities.get(&id, Kind::Function, &function.name).into()),
            );
        }
    }

    // Resolve all signatures before checking any body (forward references).
    for module in &modules {
        let module_id = context.module(&module.name)?.to_owned();
        for raw in &module.functions {
            let id = identities
                .get(&module_id, Kind::Function, &raw.name)
                .to_owned();
            let (result, result_primitive) = context.ty(&module_id, &raw.result)?;
            let mut function = Function {
                schema: 1,
                id: id.clone(),
                module: module_id.clone(),
                name: raw.name.clone(),
                params: Vec::new(),
                result,
                body: Vec::new(),
                requires: Vec::new(),
                ensures: Vec::new(),
            };
            let mut params = Vec::new();
            for raw_binding in &raw.params {
                let (binding, primitive) =
                    context.binding(&identities, &function, Kind::Param, raw_binding)?;
                function.params.push(binding);
                params.push(primitive);
            }
            context.signatures.insert(
                id,
                Signature {
                    params,
                    result: result_primitive,
                },
            );
            program.functions.push(function);
        }
    }

    for (raw, function) in modules
        .into_iter()
        .flat_map(|module| module.functions)
        .zip(&mut program.functions)
    {
        let signature = &context.signatures[&function.id];
        let param_map: Locals = function
            .params
            .iter()
            .zip(&signature.params)
            .map(|(binding, ty)| (binding.name.clone(), (binding.id.clone(), *ty)))
            .collect();
        for pred in raw.requires {
            let resolved = resolve_pred(&param_map, None, pred)?.finish(Some(Primitive::Bool))?;
            function.requires.push(resolved);
        }
        for pred in raw.ensures {
            let resolved = resolve_pred(&param_map, Some(signature.result), pred)?
                .finish(Some(Primitive::Bool))?;
            function.ensures.push(resolved);
        }
        let mut locals = param_map;
        for (raw_binding, value) in raw.lets {
            let (binding, ty) = context.binding(&identities, function, Kind::Let, &raw_binding)?;
            let value = context
                .expression(&function.module, &locals, value)?
                .finish(Some(ty))?;
            // The initializer could only see preceding bindings.
            locals.insert(binding.name.clone(), (binding.id.clone(), ty));
            function.body.push(Stmt::Let { binding, value });
        }
        let value = context
            .expression(&function.module, &locals, raw.result_expr)?
            .finish(Some(signature.result))?;
        function.body.push(Stmt::Return(value));
        function.schema = function.expected_schema();
    }
    program.schema = program
        .types
        .iter()
        .map(|ty| ty.schema)
        .chain(program.functions.iter().map(|f| f.schema))
        .max()
        .unwrap_or(1);
    Ok(program)
}

type Locals = BTreeMap<String, (String, Primitive)>;

// The bottom-up pass records known types from literals, reads, signatures,
// boolean operators and comparisons. Arithmetic propagates operand hints.
// A top-down pass propagates context and materializes unsuffixed literals.
// Both visit each node once (no search or repeated subtree inference).
struct Inferred {
    known: Option<Primitive>,
    kind: InferredKind,
}

enum InferredKind {
    Known(Expr),
    Integer(String),
    If {
        condition: Box<Inferred>,
        then_branch: Box<Inferred>,
        else_branch: Box<Inferred>,
    },
    Binary {
        op: Op,
        left: Box<Inferred>,
        right: Box<Inferred>,
    },
}

fn merge(a: Option<Primitive>, b: Option<Primitive>) -> Result<Option<Primitive>, Diagnostic> {
    match (a, b) {
        (Some(a), Some(b)) if a != b => Err(error(
            "type_mismatch",
            format!("incompatible operand or contextual types {a:?} and {b:?}"),
        )),
        _ => Ok(a.or(b)),
    }
}

impl Context {
    fn expression(
        &self,
        current: &str,
        locals: &Locals,
        raw: parser::Expr,
    ) -> Result<Inferred, Diagnostic> {
        let known = |expr, ty| Inferred {
            known: Some(ty),
            kind: InferredKind::Known(expr),
        };
        Ok(match raw.kind {
            parser::ExprKind::Read(name) => {
                let (id, ty) = locals.get(&name).ok_or_else(|| {
                    error("out_of_scope", format!("unknown local binding {name}"))
                })?;
                known(Expr::Read(id.clone()), *ty)
            }
            parser::ExprKind::Int { ty, value } => Inferred {
                known: ty,
                kind: InferredKind::Integer(value),
            },
            parser::ExprKind::Bool(value) => known(Expr::Bool(value), Primitive::Bool),
            parser::ExprKind::Unit => known(Expr::Unit, Primitive::Unit),
            parser::ExprKind::Call { function, args } => {
                let Member::Function(id) = self.member(current, &function)? else {
                    return Err(error(
                        "wrong_kind",
                        format!("{} is not a function", function.member),
                    ));
                };
                let signature = &self.signatures[id];
                if args.len() != signature.params.len() {
                    return Err(error(
                        "arity",
                        format!(
                            "function {} expects {} arguments, got {}",
                            function.member,
                            signature.params.len(),
                            args.len()
                        ),
                    ));
                }
                let args = args
                    .into_iter()
                    .zip(&signature.params)
                    .map(|(arg, ty)| self.expression(current, locals, arg)?.finish(Some(*ty)))
                    .collect::<Result<Vec<_>, _>>()?;
                known(
                    Expr::Call {
                        function: id.clone(),
                        args,
                    },
                    signature.result,
                )
            }
            parser::ExprKind::Binary { op, left, right } => {
                let left = self.expression(current, locals, *left)?;
                let right = self.expression(current, locals, *right)?;
                let operands = merge(left.known, right.known)?;
                let ty = match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div => operands,
                    Op::Eq | Op::Lt | Op::And | Op::Or => Some(Primitive::Bool),
                };
                Inferred {
                    known: ty,
                    kind: InferredKind::Binary {
                        op,
                        left: Box::new(left),
                        right: Box::new(right),
                    },
                }
            }
            parser::ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let condition = self.expression(current, locals, *condition)?;
                let then_branch = self.expression(current, locals, *then_branch)?;
                let else_branch = self.expression(current, locals, *else_branch)?;
                let ty = merge(then_branch.known, else_branch.known)?;
                Inferred {
                    known: ty,
                    kind: InferredKind::If {
                        condition: Box::new(condition),
                        then_branch: Box::new(then_branch),
                        else_branch: Box::new(else_branch),
                    },
                }
            }
            parser::ExprKind::Conversion { widen, ty, value } => {
                // Source type must come from the operand itself, independently
                // of the conversion target and its surrounding context.
                let value = Box::new(self.expression(current, locals, *value)?.finish(None)?);
                known(
                    if widen {
                        Expr::Widen { ty, value }
                    } else {
                        Expr::Convert { ty, value }
                    },
                    ty,
                )
            }
        })
    }
}

fn resolve_pred(
    params: &Locals,
    result_ty: Option<Primitive>,
    raw: parser::PredExpr,
) -> Result<InferredPred, Diagnostic> {
    let known = |pred, ty| InferredPred {
        known: Some(ty),
        kind: InferredPredKind::Known(pred),
    };
    Ok(match raw.kind {
        parser::PredKind::Param(name) => {
            let (id, ty) = params
                .get(&name)
                .ok_or_else(|| error("out_of_scope", format!("unknown parameter {name}")))?;
            known(Pred::Param(id.clone()), *ty)
        }
        parser::PredKind::Result => {
            let ty = result_ty.ok_or_else(|| {
                error(
                    "out_of_scope",
                    "result is only allowed inside ensures clauses",
                )
            })?;
            known(Pred::Result, ty)
        }
        parser::PredKind::Int { ty, value } => InferredPred {
            known: ty,
            kind: InferredPredKind::Integer(value),
        },
        parser::PredKind::Bool(value) => known(Pred::Bool(value), Primitive::Bool),
        parser::PredKind::Unit => known(Pred::Unit, Primitive::Unit),
        parser::PredKind::Not(inner) => {
            let inner = resolve_pred(params, result_ty, *inner)?;
            InferredPred {
                known: Some(Primitive::Bool),
                kind: InferredPredKind::Not(Box::new(inner)),
            }
        }
        parser::PredKind::Implies { left, right } => {
            let left = resolve_pred(params, result_ty, *left)?;
            let right = resolve_pred(params, result_ty, *right)?;
            InferredPred {
                known: Some(Primitive::Bool),
                kind: InferredPredKind::Implies {
                    left: Box::new(left),
                    right: Box::new(right),
                },
            }
        }
        parser::PredKind::Binary { op, left, right } => {
            let left = resolve_pred(params, result_ty, *left)?;
            let right = resolve_pred(params, result_ty, *right)?;
            let operands = merge(left.known, right.known)?;
            let ty = match op {
                Op::Add | Op::Sub | Op::Mul | Op::Div => operands,
                Op::Eq | Op::Lt | Op::And | Op::Or => Some(Primitive::Bool),
            };
            InferredPred {
                known: ty,
                kind: InferredPredKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
            }
        }
        parser::PredKind::Widen { ty, value } => {
            let value = Box::new(resolve_pred(params, result_ty, *value)?.finish(None)?);
            known(Pred::Widen { ty, value }, ty)
        }
    })
}

struct InferredPred {
    known: Option<Primitive>,
    kind: InferredPredKind,
}

enum InferredPredKind {
    Known(Pred),
    Integer(String),
    Not(Box<InferredPred>),
    Implies {
        left: Box<InferredPred>,
        right: Box<InferredPred>,
    },
    Binary {
        op: Op,
        left: Box<InferredPred>,
        right: Box<InferredPred>,
    },
}

impl InferredPred {
    fn finish(self, expected: Option<Primitive>) -> Result<Pred, Diagnostic> {
        let ty = merge(self.known, expected)?;
        Ok(match self.kind {
            InferredPredKind::Known(pred) => pred,
            InferredPredKind::Integer(value) => {
                let ty = ty.ok_or_else(|| {
                    error(
                        "invalid_literal",
                        "unsuffixed integer literal has no unambiguous type",
                    )
                })?;
                if !ty.is_integer() {
                    return Err(error(
                        "type_mismatch",
                        "integer literal requires an integer type",
                    ));
                }
                Pred::Int { ty, value }
            }
            InferredPredKind::Not(inner) => {
                Pred::Not(Box::new(inner.finish(Some(Primitive::Bool))?))
            }
            InferredPredKind::Implies { left, right } => Pred::Implies {
                left: Box::new(left.finish(Some(Primitive::Bool))?),
                right: Box::new(right.finish(Some(Primitive::Bool))?),
            },
            InferredPredKind::Binary { op, left, right } => {
                let operands = match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div => ty,
                    Op::And | Op::Or => Some(Primitive::Bool),
                    Op::Eq | Op::Lt => merge(left.known, right.known)?,
                };
                Pred::Binary {
                    op,
                    left: Box::new(left.finish(operands)?),
                    right: Box::new(right.finish(operands)?),
                }
            }
        })
    }
}

impl Inferred {
    fn finish(self, expected: Option<Primitive>) -> Result<Expr, Diagnostic> {
        let ty = merge(self.known, expected)?;
        Ok(match self.kind {
            InferredKind::Known(expr) => expr,
            InferredKind::Integer(value) => {
                let ty = ty.ok_or_else(|| {
                    error(
                        "invalid_literal",
                        "unsuffixed integer literal has no unambiguous type",
                    )
                })?;
                if !ty.is_integer() {
                    return Err(error(
                        "type_mismatch",
                        "integer literal requires an integer type",
                    ));
                }
                Expr::Int { ty, value }
            }
            InferredKind::If {
                condition,
                then_branch,
                else_branch,
            } => Expr::If {
                condition: Box::new(condition.finish(Some(Primitive::Bool))?),
                then_branch: Box::new(then_branch.finish(ty)?),
                else_branch: Box::new(else_branch.finish(ty)?),
            },
            InferredKind::Binary { op, left, right } => {
                let operands = match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div => ty,
                    Op::And | Op::Or => Some(Primitive::Bool),
                    Op::Eq | Op::Lt => merge(left.known, right.known)?,
                };
                Expr::Binary {
                    op,
                    left: Box::new(left.finish(operands)?),
                    right: Box::new(right.finish(operands)?),
                }
            }
        })
    }
}
