use super::{
    identity::{Identities, Kind},
    parser,
};
use crate::{
    Binding, Diagnostic, Expr, FieldDef, FieldInit, Function, L1Type, MatchArm, Module, Op, Pred,
    Primitive, Program, Snapshot, Stmt, TypeDef, TypeRef, VariantDef,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
enum ValTy {
    Prim(Primitive),
    L1(String),
}

impl ValTy {
    fn as_primitive(&self) -> Option<Primitive> {
        match self {
            Self::Prim(p) => Some(*p),
            Self::L1(_) => None,
        }
    }
}

#[derive(Clone)]
enum Member {
    Type(String, ValTy),
    Function(String),
}

struct Signature {
    params: Vec<ValTy>,
    result: ValTy,
}

struct Context {
    modules: BTreeMap<String, String>,
    imports: BTreeMap<String, BTreeSet<String>>,
    members: BTreeMap<(String, String), Member>,
    l1_types: BTreeMap<String, L1Type>,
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

    fn ty(&self, current: &str, ty: &parser::Type) -> Result<(TypeRef, ValTy), Diagnostic> {
        match ty {
            parser::Type::Primitive(primitive) => {
                Ok((TypeRef::Primitive(*primitive), ValTy::Prim(*primitive)))
            }
            parser::Type::Named(name) => match self.member(current, name)? {
                Member::Type(id, val_ty) => Ok((TypeRef::Named(id.clone()), val_ty.clone())),
                Member::Function(_) => Err(error(
                    "wrong_kind",
                    format!("{} is not a type", name.member),
                )),
            },
        }
    }

    fn type_ref_val_ty(&self, ty: &TypeRef) -> ValTy {
        match ty {
            TypeRef::Primitive(p) => ValTy::Prim(*p),
            TypeRef::Named(id) => {
                if self.l1_types.contains_key(id) {
                    ValTy::L1(id.clone())
                } else {
                    let prim = self
                        .members
                        .values()
                        .find_map(|m| match m {
                            Member::Type(tid, ValTy::Prim(p)) if tid == id => Some(*p),
                            _ => None,
                        })
                        .expect("validated type");
                    ValTy::Prim(prim)
                }
            }
        }
    }

    fn val_ty_to_type_ref(&self, vt: &ValTy) -> TypeRef {
        match vt {
            ValTy::Prim(p) => TypeRef::Primitive(*p),
            ValTy::L1(id) => TypeRef::Named(id.clone()),
        }
    }

    fn binding_with_id(
        &self,
        id: String,
        current: &str,
        raw: &parser::Binding,
    ) -> Result<(Binding, ValTy), Diagnostic> {
        let (ty, val_ty) = self.ty(current, &raw.ty)?;
        Ok((
            Binding {
                id,
                name: raw.name.clone(),
                ty,
            },
            val_ty,
        ))
    }

    fn binding(
        &self,
        identities: &Identities,
        function: &Function,
        kind: Kind,
        raw: &parser::Binding,
    ) -> Result<(Binding, ValTy), Diagnostic> {
        self.binding_with_id(
            identities.get(&function.id, kind, &raw.name).into(),
            &function.module,
            raw,
        )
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
        l1_types: BTreeMap::new(),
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
            let val_ty = match &ty.kind {
                parser::TypeKind::Scalar { repr, .. } => ValTy::Prim(*repr),
                parser::TypeKind::Record { .. }
                | parser::TypeKind::Array { .. }
                | parser::TypeKind::Enum { .. } => ValTy::L1(type_id.clone()),
            };
            context
                .members
                .insert((id.clone(), ty.name.clone()), Member::Type(type_id, val_ty));
        }
        for function in &module.functions {
            context.members.insert(
                (id.clone(), function.name.clone()),
                Member::Function(identities.get(&id, Kind::Function, &function.name).into()),
            );
        }
    }

    // Resolve type definitions once all module members and imports are registered.
    for module in &modules {
        let module_id = context.module(&module.name)?.to_owned();
        for raw_ty in &module.types {
            let type_id = identities
                .get(&module_id, Kind::Type, &raw_ty.name)
                .to_owned();
            let (repr, bounds, l1) = match &raw_ty.kind {
                parser::TypeKind::Scalar { repr, bounds } => (*repr, bounds.clone(), None),
                parser::TypeKind::Record { fields } => {
                    let mut resolved = Vec::with_capacity(fields.len());
                    for field in fields {
                        let (ty, _) = context.ty(&module_id, &field.ty)?;
                        resolved.push(FieldDef {
                            name: field.name.clone(),
                            ty,
                        });
                    }
                    (
                        Primitive::Unit,
                        None,
                        Some(L1Type::Record { fields: resolved }),
                    )
                }
                parser::TypeKind::Array { elem, len } => {
                    let (elem_ty, _) = context.ty(&module_id, elem)?;
                    (
                        Primitive::Unit,
                        None,
                        Some(L1Type::Array {
                            elem: elem_ty,
                            len: *len,
                        }),
                    )
                }
                parser::TypeKind::Enum { variants } => {
                    let mut resolved = Vec::with_capacity(variants.len());
                    for variant in variants {
                        let payload = variant
                            .payload
                            .as_ref()
                            .map(|ty| context.ty(&module_id, ty).map(|(r, _)| r))
                            .transpose()?;
                        resolved.push(VariantDef {
                            name: variant.name.clone(),
                            payload,
                        });
                    }
                    (
                        Primitive::Unit,
                        None,
                        Some(L1Type::Enum { variants: resolved }),
                    )
                }
            };
            if let Some(l1_def) = &l1 {
                context.l1_types.insert(type_id.clone(), l1_def.clone());
            }
            let mut typedef = TypeDef {
                schema: 1,
                id: type_id,
                module: module_id.clone(),
                name: raw_ty.name.clone(),
                repr,
                bounds,
                l1,
            };
            typedef.schema = typedef.expected_schema();
            program.types.push(typedef);
        }
    }

    // Resolve all signatures before checking any body (forward references).
    for module in &modules {
        let module_id = context.module(&module.name)?.to_owned();
        for raw in &module.functions {
            let id = identities
                .get(&module_id, Kind::Function, &raw.name)
                .to_owned();
            let (result, result_ty) = context.ty(&module_id, &raw.result)?;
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
                let (binding, val_ty) =
                    context.binding(&identities, &function, Kind::Param, raw_binding)?;
                function.params.push(binding);
                params.push(val_ty);
            }
            context.signatures.insert(
                id,
                Signature {
                    params,
                    result: result_ty,
                },
            );
            program.functions.push(function);
        }
    }

    let l1_type_ids: BTreeSet<&str> = context.l1_types.keys().map(String::as_str).collect();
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
            .map(|(binding, ty)| (binding.name.clone(), (binding.id.clone(), ty.clone())))
            .collect();
        for pred in raw.requires {
            let resolved = resolve_pred(&param_map, None, pred)?
                .finish(Some(&ValTy::Prim(Primitive::Bool)))?;
            function.requires.push(resolved);
        }
        for pred in raw.ensures {
            let resolved = resolve_pred(&param_map, Some(&signature.result), pred)?
                .finish(Some(&ValTy::Prim(Primitive::Bool)))?;
            function.ensures.push(resolved);
        }
        let mut alloc = IdAlloc::Manifest {
            identities: &identities,
            owner: &function.id,
        };
        function.body = resolve_stmts(
            &context,
            function,
            &param_map,
            &signature.result,
            raw.stmts,
            raw.result_expr,
            &mut alloc,
        )?;
        function.schema = crate::check::function_expected_schema(function, &l1_type_ids);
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

fn snapshot_type_val_ty(program: &Program, ty: &TypeRef) -> ValTy {
    match ty {
        TypeRef::Primitive(p) => ValTy::Prim(*p),
        TypeRef::Named(id) => {
            let idx = program
                .types
                .binary_search_by(|t| t.id.as_str().cmp(id))
                .expect("validated type");
            if program.types[idx].l1.is_some() {
                ValTy::L1(id.clone())
            } else {
                ValTy::Prim(program.types[idx].repr)
            }
        }
    }
}

impl Context {
    fn from_snapshot(snapshot: &Snapshot) -> Self {
        let program = snapshot.program();
        let modules = program
            .modules
            .iter()
            .map(|m| (m.name.clone(), m.id.clone()))
            .collect();
        let imports = program
            .modules
            .iter()
            .map(|m| (m.id.clone(), m.imports.iter().cloned().collect()))
            .collect();
        let mut members = BTreeMap::new();
        let mut l1_types = BTreeMap::new();
        for t in &program.types {
            let vt = if let Some(l1) = &t.l1 {
                l1_types.insert(t.id.clone(), l1.clone());
                ValTy::L1(t.id.clone())
            } else {
                ValTy::Prim(t.repr)
            };
            members.insert(
                (t.module.clone(), t.name.clone()),
                Member::Type(t.id.clone(), vt),
            );
        }
        let mut signatures = BTreeMap::new();
        for f in &program.functions {
            members.insert(
                (f.module.clone(), f.name.clone()),
                Member::Function(f.id.clone()),
            );
            let params = f
                .params
                .iter()
                .map(|p| snapshot_type_val_ty(program, &p.ty))
                .collect();
            let result = snapshot_type_val_ty(program, &f.result);
            signatures.insert(f.id.clone(), Signature { params, result });
        }
        Self {
            modules,
            imports,
            members,
            l1_types,
            signatures,
        }
    }
}

enum IdAlloc<'a> {
    Manifest {
        identities: &'a Identities,
        owner: &'a str,
    },
    Fresh {
        prefix: &'a str,
        counter: usize,
        used: BTreeSet<String>,
    },
}

impl<'a> IdAlloc<'a> {
    fn next_id(&mut self, name: &str) -> String {
        match self {
            Self::Manifest { identities, owner } => identities.get(owner, Kind::Let, name).into(),
            Self::Fresh {
                prefix,
                counter,
                used,
            } => loop {
                *counter += 1;
                let candidate = format!("{prefix}_let_{counter}");
                if used.insert(candidate.clone()) {
                    return candidate;
                }
            },
        }
    }
}

fn collect_snapshot_stmt_binding_ids(stmt: &Stmt, used: &mut BTreeSet<String>) {
    let mut exprs = Vec::new();
    match stmt {
        Stmt::Let { binding, value } => {
            used.insert(binding.id.clone());
            exprs.push(value);
        }
        Stmt::ForRange {
            index,
            start,
            end,
            acc,
            init,
            step,
            ..
        } => {
            used.insert(index.id.clone());
            used.insert(acc.id.clone());
            exprs.extend([start, end, init, step]);
        }
        Stmt::Return(expr) => exprs.push(expr),
    }
    while let Some(expr) = exprs.pop() {
        match expr {
            Expr::Read(_) | Expr::Int { .. } | Expr::Bool(_) | Expr::Unit => {}
            Expr::Binary { left, right, .. }
            | Expr::Index {
                array: left,
                index: right,
            } => {
                exprs.push(left);
                exprs.push(right);
            }
            Expr::Call { args, .. } | Expr::ArrayLit { items: args, .. } => {
                exprs.extend(args.iter());
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                exprs.push(condition);
                exprs.push(then_branch);
                exprs.push(else_branch);
            }
            Expr::Widen { value, .. }
            | Expr::Convert { value, .. }
            | Expr::Field { record: value, .. } => exprs.push(value),
            Expr::RecordLit { fields, .. } => {
                for f in fields {
                    exprs.push(&f.value);
                }
            }
            Expr::Variant {
                payload: Some(p), ..
            } => exprs.push(p),
            Expr::Variant { payload: None, .. } => {}
            Expr::Match { scrutinee, arms } => {
                exprs.push(scrutinee);
                for arm in arms {
                    if let Some(b) = &arm.binding {
                        used.insert(b.id.clone());
                    }
                    exprs.push(&arm.body);
                }
            }
        }
    }
}

fn resolve_stmts(
    context: &Context,
    function: &Function,
    param_map: &Locals,
    result_ty: &ValTy,
    raw_stmts: Vec<parser::RawStmt>,
    raw_result: parser::Expr,
    alloc: &mut IdAlloc<'_>,
) -> Result<Vec<Stmt>, Diagnostic> {
    let mut locals = param_map.clone();
    let mut stmts = Vec::with_capacity(raw_stmts.len() + 1);
    for stmt in raw_stmts {
        match stmt {
            parser::RawStmt::Let {
                binding: raw_binding,
                value,
            } => {
                if matches!(alloc, IdAlloc::Fresh { .. }) && locals.contains_key(&raw_binding.name)
                {
                    return Err(Diagnostic::new(
                        "duplicate_name",
                        "/source",
                        format!("duplicate name {} in namespace", raw_binding.name),
                        Some(&function.id),
                    ));
                }
                let id = alloc.next_id(&raw_binding.name);
                let (binding, ty) = context.binding_with_id(id, &function.module, &raw_binding)?;
                let value = context
                    .expression(&function.module, &locals, value, alloc)?
                    .finish(Some(&ty), context)?;
                locals.insert(binding.name.clone(), (binding.id.clone(), ty));
                stmts.push(Stmt::Let { binding, value });
            }
            parser::RawStmt::ForRange {
                index: raw_index,
                start,
                end,
                acc: raw_acc,
                init,
                invariant,
                step,
            } => {
                if matches!(alloc, IdAlloc::Fresh { .. })
                    && (locals.contains_key(&raw_index.name)
                        || locals.contains_key(&raw_acc.name)
                        || raw_index.name == raw_acc.name)
                {
                    return Err(Diagnostic::new(
                        "duplicate_name",
                        "/source",
                        "duplicate binding name in for_range",
                        Some(&function.id),
                    ));
                }
                let index_id = alloc.next_id(&raw_index.name);
                let (index, index_ty) =
                    context.binding_with_id(index_id, &function.module, &raw_index)?;
                if !index_ty.as_primitive().is_some_and(Primitive::is_integer) {
                    return Err(error(
                        "type_mismatch",
                        "for_range index must have an integer primitive type",
                    ));
                }
                let start = context
                    .expression(&function.module, &locals, start, alloc)?
                    .finish(Some(&index_ty), context)?;
                let end = context
                    .expression(&function.module, &locals, end, alloc)?
                    .finish(Some(&index_ty), context)?;
                let acc_id = alloc.next_id(&raw_acc.name);
                let (acc, acc_ty) = context.binding_with_id(acc_id, &function.module, &raw_acc)?;
                let init = context
                    .expression(&function.module, &locals, init, alloc)?
                    .finish(Some(&acc_ty), context)?;

                let mut step_locals = locals.clone();
                step_locals.insert(index.name.clone(), (index.id.clone(), index_ty.clone()));
                step_locals.insert(acc.name.clone(), (acc.id.clone(), acc_ty.clone()));
                let step = context
                    .expression(&function.module, &step_locals, step, alloc)?
                    .finish(Some(&acc_ty), context)?;

                let invariant = invariant
                    .map(|raw_inv| {
                        let mut inv_params = param_map.clone();
                        inv_params.insert(index.name.clone(), (index.id.clone(), index_ty));
                        inv_params.insert(acc.name.clone(), (acc.id.clone(), acc_ty.clone()));
                        resolve_pred(&inv_params, None, raw_inv)?
                            .finish(Some(&ValTy::Prim(Primitive::Bool)))
                    })
                    .transpose()?;

                locals.insert(acc.name.clone(), (acc.id.clone(), acc_ty));
                stmts.push(Stmt::ForRange {
                    index,
                    start,
                    end,
                    acc,
                    init,
                    invariant,
                    step,
                });
            }
        }
    }
    let ret = context
        .expression(&function.module, &locals, raw_result, alloc)?
        .finish(Some(result_ty), context)?;
    stmts.push(Stmt::Return(ret));
    Ok(stmts)
}

pub(super) fn resolve_body(
    snapshot: &Snapshot,
    function: &Function,
    raw_stmts: Vec<parser::RawStmt>,
    raw_result: parser::Expr,
) -> Result<Vec<Stmt>, Diagnostic> {
    let context = Context::from_snapshot(snapshot);
    let signature = &context.signatures[&function.id];
    let param_map: Locals = function
        .params
        .iter()
        .zip(&signature.params)
        .map(|(binding, ty)| (binding.name.clone(), (binding.id.clone(), ty.clone())))
        .collect();

    let program = snapshot.program();
    let mut used_ids = BTreeSet::new();
    for m in &program.modules {
        used_ids.insert(m.id.clone());
    }
    for t in &program.types {
        used_ids.insert(t.id.clone());
    }
    for f in &program.functions {
        used_ids.insert(f.id.clone());
        for p in &f.params {
            used_ids.insert(p.id.clone());
        }
        if f.id != function.id {
            for stmt in &f.body {
                collect_snapshot_stmt_binding_ids(stmt, &mut used_ids);
            }
        }
    }
    let mut alloc = IdAlloc::Fresh {
        prefix: &function.id,
        counter: 0,
        used: used_ids,
    };
    resolve_stmts(
        &context,
        function,
        &param_map,
        &signature.result,
        raw_stmts,
        raw_result,
        &mut alloc,
    )
}

pub(super) fn resolve_contracts(
    snapshot: &Snapshot,
    function: &Function,
    raw_requires: Vec<parser::PredExpr>,
    raw_ensures: Vec<parser::PredExpr>,
) -> Result<(Vec<Pred>, Vec<Pred>), Diagnostic> {
    let context = Context::from_snapshot(snapshot);
    let signature = &context.signatures[&function.id];
    let param_map: Locals = function
        .params
        .iter()
        .zip(&signature.params)
        .map(|(binding, ty)| (binding.name.clone(), (binding.id.clone(), ty.clone())))
        .collect();
    let bool_ty = ValTy::Prim(Primitive::Bool);
    let mut requires = Vec::with_capacity(raw_requires.len());
    for pred in raw_requires {
        requires.push(resolve_pred(&param_map, None, pred)?.finish(Some(&bool_ty))?);
    }
    let mut ensures = Vec::with_capacity(raw_ensures.len());
    for pred in raw_ensures {
        ensures
            .push(resolve_pred(&param_map, Some(&signature.result), pred)?.finish(Some(&bool_ty))?);
    }
    Ok((requires, ensures))
}

type Locals = BTreeMap<String, (String, ValTy)>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum ExprValTy {
    Exact(ValTy),
    ArrayLit { elem: Option<ValTy>, len: usize },
}

// The bottom-up pass records known types from literals, reads, signatures,
// boolean operators and comparisons. Arithmetic propagates operand hints.
// A top-down pass propagates context and materializes unsuffixed literals.
// Both visit each node once (no search or repeated subtree inference).
struct Inferred {
    known: Option<ExprValTy>,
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
    ArrayLit {
        items: Vec<Inferred>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<(String, Option<Binding>, Box<Inferred>)>,
    },
}

fn merge_val(a: Option<ValTy>, b: Option<ValTy>) -> Result<Option<ValTy>, Diagnostic> {
    match (a, b) {
        (Some(a), Some(b)) if a != b => Err(error(
            "type_mismatch",
            format!("incompatible operand or contextual types {a:?} and {b:?}"),
        )),
        (Some(a), _) => Ok(Some(a)),
        (None, b) => Ok(b),
    }
}

fn merge_expr_val(
    a: Option<ExprValTy>,
    b: Option<ExprValTy>,
    ctx: &Context,
) -> Result<Option<ExprValTy>, Diagnostic> {
    match (a, b) {
        (None, x) | (x, None) => Ok(x),
        (Some(ExprValTy::Exact(l)), Some(ExprValTy::Exact(r))) => {
            if l != r {
                Err(error(
                    "type_mismatch",
                    format!("incompatible operand or contextual types {l:?} and {r:?}"),
                ))
            } else {
                Ok(Some(ExprValTy::Exact(l)))
            }
        }
        (Some(ExprValTy::Exact(ValTy::L1(id))), Some(ExprValTy::ArrayLit { elem, len }))
        | (Some(ExprValTy::ArrayLit { elem, len }), Some(ExprValTy::Exact(ValTy::L1(id)))) => {
            if let Some(L1Type::Array {
                elem: exp_elem,
                len: exp_len,
            }) = ctx.l1_types.get(&id)
            {
                if *exp_len == len {
                    let exp_vt = ctx.type_ref_val_ty(exp_elem);
                    merge_val(Some(exp_vt), elem)?;
                    return Ok(Some(ExprValTy::Exact(ValTy::L1(id))));
                }
            }
            Err(error(
                "type_mismatch",
                format!("array literal of length {len} is incompatible with {id}"),
            ))
        }
        (
            Some(ExprValTy::ArrayLit { elem: le, len: ll }),
            Some(ExprValTy::ArrayLit { elem: re, len: rl }),
        ) => {
            if ll != rl {
                return Err(error(
                    "type_mismatch",
                    format!("incompatible array literal lengths {ll} and {rl}"),
                ));
            }
            let merged = merge_val(le, re)?;
            Ok(Some(ExprValTy::ArrayLit {
                elem: merged,
                len: ll,
            }))
        }
        (Some(l), Some(r)) => Err(error(
            "type_mismatch",
            format!("incompatible operand or contextual types {l:?} and {r:?}"),
        )),
    }
}

impl Context {
    fn expression(
        &self,
        current: &str,
        locals: &Locals,
        raw: parser::Expr,
        alloc: &mut IdAlloc<'_>,
    ) -> Result<Inferred, Diagnostic> {
        let known = |expr, ty: ValTy| Inferred {
            known: Some(ExprValTy::Exact(ty)),
            kind: InferredKind::Known(expr),
        };
        Ok(match raw.kind {
            parser::ExprKind::Read(name) => {
                let (id, ty) = locals.get(&name).ok_or_else(|| {
                    error("out_of_scope", format!("unknown local binding {name}"))
                })?;
                known(Expr::Read(id.clone()), ty.clone())
            }
            parser::ExprKind::Int { ty, value } => Inferred {
                known: ty.map(|p| ExprValTy::Exact(ValTy::Prim(p))),
                kind: InferredKind::Integer(value),
            },
            parser::ExprKind::Bool(value) => known(Expr::Bool(value), ValTy::Prim(Primitive::Bool)),
            parser::ExprKind::Unit => known(Expr::Unit, ValTy::Prim(Primitive::Unit)),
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
                    .map(|(arg, ty)| {
                        self.expression(current, locals, arg, alloc)?
                            .finish(Some(ty), self)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                known(
                    Expr::Call {
                        function: id.clone(),
                        args,
                    },
                    signature.result.clone(),
                )
            }
            parser::ExprKind::Binary { op, left, right } => {
                let left = self.expression(current, locals, *left, alloc)?;
                let right = self.expression(current, locals, *right, alloc)?;
                let operands = merge_expr_val(left.known.clone(), right.known.clone(), self)?;
                let ty = match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div => operands,
                    Op::Eq | Op::Lt | Op::And | Op::Or => {
                        Some(ExprValTy::Exact(ValTy::Prim(Primitive::Bool)))
                    }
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
                let condition = self.expression(current, locals, *condition, alloc)?;
                let then_branch = self.expression(current, locals, *then_branch, alloc)?;
                let else_branch = self.expression(current, locals, *else_branch, alloc)?;
                let ty =
                    merge_expr_val(then_branch.known.clone(), else_branch.known.clone(), self)?;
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
                let value = Box::new(
                    self.expression(current, locals, *value, alloc)?
                        .finish(None, self)?,
                );
                known(
                    if widen {
                        Expr::Widen { ty, value }
                    } else {
                        Expr::Convert { ty, value }
                    },
                    ValTy::Prim(ty),
                )
            }
            parser::ExprKind::ArrayLit { items } => {
                let mut resolved_items = Vec::with_capacity(items.len());
                let mut elem_ty: Option<ValTy> = None;
                for item in items {
                    let inf = self.expression(current, locals, item, alloc)?;
                    if let Some(ExprValTy::Exact(vt)) = &inf.known {
                        elem_ty = merge_val(elem_ty, Some(vt.clone()))?;
                    }
                    resolved_items.push(inf);
                }
                let len = resolved_items.len();
                Inferred {
                    known: Some(ExprValTy::ArrayLit { elem: elem_ty, len }),
                    kind: InferredKind::ArrayLit {
                        items: resolved_items,
                    },
                }
            }
            parser::ExprKind::Index { array, index } => {
                let arr_inf = self.expression(current, locals, *array, alloc)?;
                let elem_vt = match &arr_inf.known {
                    Some(ExprValTy::Exact(ValTy::L1(id))) => match self.l1_types.get(id) {
                        Some(L1Type::Array { elem, .. }) => self.type_ref_val_ty(elem),
                        _ => {
                            return Err(error(
                                "type_mismatch",
                                "index target must have an array type",
                            ));
                        }
                    },
                    Some(ExprValTy::ArrayLit { elem: Some(e), .. }) => e.clone(),
                    _ => {
                        return Err(error(
                            "type_mismatch",
                            "index target must have an array type",
                        ));
                    }
                };
                let arr_expr = arr_inf.finish(None, self)?;
                let idx_expr = self
                    .expression(current, locals, *index, alloc)?
                    .finish(None, self)?;
                known(
                    Expr::Index {
                        array: Box::new(arr_expr),
                        index: Box::new(idx_expr),
                    },
                    elem_vt,
                )
            }
            parser::ExprKind::RecordLit { ty, fields } => {
                let Member::Type(ty_id, ValTy::L1(l1_id)) = self.member(current, &ty)? else {
                    return Err(error(
                        "type_mismatch",
                        format!("{} is not an L1 record type", ty.member),
                    ));
                };
                let ty_id = ty_id.clone();
                let Some(L1Type::Record { fields: def_fields }) = self.l1_types.get(l1_id) else {
                    return Err(error(
                        "type_mismatch",
                        format!("{} is not a record type", ty.member),
                    ));
                };
                let field_map: BTreeMap<&str, ValTy> = def_fields
                    .iter()
                    .map(|f| (f.name.as_str(), self.type_ref_val_ty(&f.ty)))
                    .collect();
                let mut inits = Vec::with_capacity(fields.len());
                for (fname, fexpr) in fields {
                    let expected_vt = field_map.get(fname.as_str()).ok_or_else(|| {
                        error(
                            "unknown_field",
                            format!("unknown field {fname} on record {}", ty.member),
                        )
                    })?;
                    let value = self
                        .expression(current, locals, fexpr, alloc)?
                        .finish(Some(expected_vt), self)?;
                    inits.push(FieldInit {
                        field: fname,
                        value,
                    });
                }
                known(
                    Expr::RecordLit {
                        ty: ty_id.clone(),
                        fields: inits,
                    },
                    ValTy::L1(ty_id),
                )
            }
            parser::ExprKind::Field { record, field } => {
                let rec_inf = self.expression(current, locals, *record, alloc)?;
                let Some(ExprValTy::Exact(ValTy::L1(rec_id))) = &rec_inf.known else {
                    return Err(error(
                        "type_mismatch",
                        "field access requires a record type",
                    ));
                };
                let Some(L1Type::Record { fields }) = self.l1_types.get(rec_id) else {
                    return Err(error(
                        "type_mismatch",
                        "field access requires a record type",
                    ));
                };
                let fdef = fields.iter().find(|f| f.name == field).ok_or_else(|| {
                    error("unknown_field", format!("unknown field {field} on record"))
                })?;
                let field_vt = self.type_ref_val_ty(&fdef.ty);
                let rec_expr = rec_inf.finish(None, self)?;
                known(
                    Expr::Field {
                        record: Box::new(rec_expr),
                        field,
                    },
                    field_vt,
                )
            }
            parser::ExprKind::Variant {
                ty,
                variant,
                payload,
            } => {
                let Member::Type(ty_id, ValTy::L1(l1_id)) = self.member(current, &ty)? else {
                    return Err(error(
                        "type_mismatch",
                        format!("{} is not an L1 enum type", ty.member),
                    ));
                };
                let ty_id = ty_id.clone();
                let Some(L1Type::Enum { variants }) = self.l1_types.get(l1_id) else {
                    return Err(error(
                        "type_mismatch",
                        format!("{} is not an enum type", ty.member),
                    ));
                };
                let vdef = variants.iter().find(|v| v.name == variant).ok_or_else(|| {
                    error(
                        "unknown_variant",
                        format!("unknown variant {variant} on enum {}", ty.member),
                    )
                })?;
                let resolved_payload = match (&vdef.payload, payload) {
                    (Some(pt_ref), Some(pexpr)) => {
                        let pvt = self.type_ref_val_ty(pt_ref);
                        Some(Box::new(
                            self.expression(current, locals, *pexpr, alloc)?
                                .finish(Some(&pvt), self)?,
                        ))
                    }
                    (None, None) => None,
                    _ => {
                        return Err(error(
                            "type_mismatch",
                            format!("payload mismatch for variant {variant}"),
                        ));
                    }
                };
                known(
                    Expr::Variant {
                        ty: ty_id.clone(),
                        variant,
                        payload: resolved_payload,
                    },
                    ValTy::L1(ty_id),
                )
            }
            parser::ExprKind::Match { scrutinee, arms } => {
                let scrut_inf = self.expression(current, locals, *scrutinee, alloc)?;
                let Some(ExprValTy::Exact(ValTy::L1(enum_id))) = scrut_inf.known.clone() else {
                    return Err(error(
                        "type_mismatch",
                        "match scrutinee must have an L1 enum type",
                    ));
                };
                let Some(L1Type::Enum { variants }) = self.l1_types.get(&enum_id).cloned() else {
                    return Err(error(
                        "type_mismatch",
                        "match scrutinee must have an L1 enum type",
                    ));
                };
                let scrut_expr = scrut_inf.finish(None, self)?;
                let mut resolved_arms = Vec::with_capacity(arms.len());
                let mut merged_ty: Option<ExprValTy> = None;
                for arm in arms {
                    let vdef =
                        variants
                            .iter()
                            .find(|v| v.name == arm.variant)
                            .ok_or_else(|| {
                                error(
                                    "unknown_variant",
                                    format!("unknown variant {} in match arm", arm.variant),
                                )
                            })?;
                    let mut arm_locals = locals.clone();
                    let arm_binding = match (&vdef.payload, arm.binding_name, arm.binding_ty) {
                        (Some(payload_ref), Some(bname), explicit_ty) => {
                            let expected_vt = self.type_ref_val_ty(payload_ref);
                            let binding_ty = if let Some(ety) = explicit_ty {
                                let (tr, vt) = self.ty(current, &ety)?;
                                if vt != expected_vt {
                                    return Err(error(
                                        "type_mismatch",
                                        format!("match binding {bname} type mismatch"),
                                    ));
                                }
                                tr
                            } else {
                                payload_ref.clone()
                            };
                            if matches!(alloc, IdAlloc::Fresh { .. })
                                && arm_locals.contains_key(&bname)
                            {
                                return Err(error(
                                    "duplicate_name",
                                    format!("duplicate binding name {bname}"),
                                ));
                            }
                            let bid = alloc.next_id(&bname);
                            arm_locals.insert(bname.clone(), (bid.clone(), expected_vt));
                            Some(Binding {
                                id: bid,
                                name: bname,
                                ty: binding_ty,
                            })
                        }
                        (None, None, None) => None,
                        _ => {
                            return Err(error(
                                "type_mismatch",
                                format!("match arm binding mismatch for variant {}", arm.variant),
                            ));
                        }
                    };
                    let body_inf = self.expression(current, &arm_locals, arm.body, alloc)?;
                    merged_ty = merge_expr_val(merged_ty, body_inf.known.clone(), self)?;
                    resolved_arms.push((arm.variant, arm_binding, Box::new(body_inf)));
                }
                Inferred {
                    known: merged_ty,
                    kind: InferredKind::Match {
                        scrutinee: Box::new(scrut_expr),
                        arms: resolved_arms,
                    },
                }
            }
        })
    }
}

fn resolve_pred(
    params: &Locals,
    result_ty: Option<&ValTy>,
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
            known(Pred::Param(id.clone()), ty.clone())
        }
        parser::PredKind::Result => {
            let ty = result_ty.ok_or_else(|| {
                error(
                    "out_of_scope",
                    "result is only allowed inside ensures clauses",
                )
            })?;
            known(Pred::Result, ty.clone())
        }
        parser::PredKind::Int { ty, value } => InferredPred {
            known: ty.map(ValTy::Prim),
            kind: InferredPredKind::Integer(value),
        },
        parser::PredKind::Bool(value) => known(Pred::Bool(value), ValTy::Prim(Primitive::Bool)),
        parser::PredKind::Unit => known(Pred::Unit, ValTy::Prim(Primitive::Unit)),
        parser::PredKind::Not(inner) => {
            let inner = resolve_pred(params, result_ty, *inner)?;
            InferredPred {
                known: Some(ValTy::Prim(Primitive::Bool)),
                kind: InferredPredKind::Not(Box::new(inner)),
            }
        }
        parser::PredKind::Implies { left, right } => {
            let left = resolve_pred(params, result_ty, *left)?;
            let right = resolve_pred(params, result_ty, *right)?;
            InferredPred {
                known: Some(ValTy::Prim(Primitive::Bool)),
                kind: InferredPredKind::Implies {
                    left: Box::new(left),
                    right: Box::new(right),
                },
            }
        }
        parser::PredKind::Binary { op, left, right } => {
            let left = resolve_pred(params, result_ty, *left)?;
            let right = resolve_pred(params, result_ty, *right)?;
            let operands = merge_val(left.known.clone(), right.known.clone())?;
            let ty = match op {
                Op::Add | Op::Sub | Op::Mul | Op::Div => operands,
                Op::Eq | Op::Lt | Op::And | Op::Or => Some(ValTy::Prim(Primitive::Bool)),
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
            known(Pred::Widen { ty, value }, ValTy::Prim(ty))
        }
    })
}

struct InferredPred {
    known: Option<ValTy>,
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
    fn finish(self, expected: Option<&ValTy>) -> Result<Pred, Diagnostic> {
        let ty = merge_val(self.known, expected.cloned())?;
        Ok(match self.kind {
            InferredPredKind::Known(pred) => pred,
            InferredPredKind::Integer(value) => {
                let ty = ty.and_then(|vt| vt.as_primitive()).ok_or_else(|| {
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
                Pred::Not(Box::new(inner.finish(Some(&ValTy::Prim(Primitive::Bool)))?))
            }
            InferredPredKind::Implies { left, right } => Pred::Implies {
                left: Box::new(left.finish(Some(&ValTy::Prim(Primitive::Bool)))?),
                right: Box::new(right.finish(Some(&ValTy::Prim(Primitive::Bool)))?),
            },
            InferredPredKind::Binary { op, left, right } => {
                let operands = match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div => ty,
                    Op::And | Op::Or => Some(ValTy::Prim(Primitive::Bool)),
                    Op::Eq | Op::Lt => merge_val(left.known.clone(), right.known.clone())?,
                };
                Pred::Binary {
                    op,
                    left: Box::new(left.finish(operands.as_ref())?),
                    right: Box::new(right.finish(operands.as_ref())?),
                }
            }
        })
    }
}

impl Inferred {
    fn finish(self, expected: Option<&ValTy>, ctx: &Context) -> Result<Expr, Diagnostic> {
        let expected_expr = expected.cloned().map(ExprValTy::Exact);
        let merged = merge_expr_val(self.known, expected_expr, ctx)?;
        let exact_ty = match &merged {
            Some(ExprValTy::Exact(vt)) => Some(vt),
            Some(ExprValTy::ArrayLit { .. }) | None => None,
        };
        Ok(match self.kind {
            InferredKind::Known(expr) => expr,
            InferredKind::Integer(value) => {
                let ty = exact_ty.and_then(|vt| vt.as_primitive()).ok_or_else(|| {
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
                condition: Box::new(condition.finish(Some(&ValTy::Prim(Primitive::Bool)), ctx)?),
                then_branch: Box::new(then_branch.finish(exact_ty.or(expected), ctx)?),
                else_branch: Box::new(else_branch.finish(exact_ty.or(expected), ctx)?),
            },
            InferredKind::Binary { op, left, right } => {
                let operands = match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div => exact_ty.cloned(),
                    Op::And | Op::Or => Some(ValTy::Prim(Primitive::Bool)),
                    Op::Eq | Op::Lt => {
                        match merge_expr_val(left.known.clone(), right.known.clone(), ctx)? {
                            Some(ExprValTy::Exact(vt)) => Some(vt),
                            _ => None,
                        }
                    }
                };
                Expr::Binary {
                    op,
                    left: Box::new(left.finish(operands.as_ref(), ctx)?),
                    right: Box::new(right.finish(operands.as_ref(), ctx)?),
                }
            }
            InferredKind::ArrayLit { items } => {
                let (elem_ty_ref, item_expected): (TypeRef, ValTy) = match expected {
                    Some(ValTy::L1(id)) => {
                        let Some(L1Type::Array { elem, .. }) = ctx.l1_types.get(id) else {
                            return Err(error(
                                "type_mismatch",
                                format!("expected {id}, found array literal"),
                            ));
                        };
                        (elem.clone(), ctx.type_ref_val_ty(elem))
                    }
                    Some(other) => {
                        return Err(error(
                            "type_mismatch",
                            format!("expected {other:?}, found array literal"),
                        ));
                    }
                    None => match merged {
                        Some(ExprValTy::ArrayLit { elem: Some(vt), .. }) => {
                            (ctx.val_ty_to_type_ref(&vt), vt)
                        }
                        _ => {
                            return Err(error(
                                "invalid_literal",
                                "unsuffixed array literal has no unambiguous element type",
                            ));
                        }
                    },
                };
                let finished_items = items
                    .into_iter()
                    .map(|item| item.finish(Some(&item_expected), ctx))
                    .collect::<Result<Vec<_>, _>>()?;
                Expr::ArrayLit {
                    elem_ty: elem_ty_ref,
                    items: finished_items,
                }
            }
            InferredKind::Match { scrutinee, arms } => {
                let target_vt = exact_ty.or(expected);
                let finished_arms = arms
                    .into_iter()
                    .map(|(variant, binding, body)| {
                        Ok(MatchArm {
                            variant,
                            binding,
                            body: Box::new(body.finish(target_vt, ctx)?),
                        })
                    })
                    .collect::<Result<Vec<_>, Diagnostic>>()?;
                Expr::Match {
                    scrutinee,
                    arms: finished_arms,
                }
            }
        })
    }
}
