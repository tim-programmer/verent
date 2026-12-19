use super::{display_name, primitive_name};
use crate::{
    ContractSummary, Expr, Function, L1Type, Module, Op, Pred, Program, Snapshot, Stmt, TypeDef,
    TypeRef,
};
use std::collections::BTreeMap;
use std::fmt::Write;

struct Renderer<'a> {
    modules: BTreeMap<&'a str, &'a str>,
    members: BTreeMap<&'a str, (&'a str, &'a str)>,
}

impl<'a> Renderer<'a> {
    fn from_program(program: &'a Program) -> Self {
        Self {
            modules: program
                .modules
                .iter()
                .map(|module| (module.id.as_str(), module.name.as_str()))
                .collect(),
            members: program
                .types
                .iter()
                .map(|ty| (ty.id.as_str(), (ty.module.as_str(), ty.name.as_str())))
                .chain(
                    program
                        .functions
                        .iter()
                        .map(|f| (f.id.as_str(), (f.module.as_str(), f.name.as_str()))),
                )
                .collect(),
        }
    }
    fn qualified(&self, out: &mut String, current: &str, id: &str) {
        let (module, name) = self.members[id];
        if module != current {
            display_name(out, self.modules[module]);
            out.push('.');
        }
        display_name(out, name);
    }

    fn ty(&self, out: &mut String, current: &str, ty: &TypeRef) {
        match ty {
            TypeRef::Primitive(ty) => out.push_str(primitive_name(*ty)),
            TypeRef::Named(id) => self.qualified(out, current, id),
        }
    }

    fn expr(
        &self,
        out: &mut String,
        current: &str,
        locals: &BTreeMap<&str, &str>,
        expr: &Expr,
        parenthesize_binary: bool,
        allow_record_lit: bool,
    ) {
        match expr {
            Expr::Read(id) => display_name(out, locals[id.as_str()]),
            Expr::Int { ty, value } => {
                write!(out, "{value}{}", primitive_name(*ty)).expect("string writes cannot fail")
            }
            Expr::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Expr::Unit => out.push_str("()"),
            Expr::Binary { op, left, right } => {
                // Fully parenthesize nested binary nodes. This preserves even
                // non-associative operations and the exact evaluation tree.
                if parenthesize_binary {
                    out.push('(');
                }
                let inner_allow_record = allow_record_lit || parenthesize_binary;
                self.expr(out, current, locals, left, true, inner_allow_record);
                out.push_str(op_symbol(*op));
                self.expr(out, current, locals, right, true, inner_allow_record);
                if parenthesize_binary {
                    out.push(')');
                }
            }
            Expr::Call { function, args } => {
                self.qualified(out, current, function);
                out.push('(');
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.expr(out, current, locals, arg, false, true);
                }
                out.push(')');
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                out.push_str("if ");
                self.expr(out, current, locals, condition, false, false);
                out.push_str(" { ");
                self.expr(out, current, locals, then_branch, false, true);
                out.push_str(" } else { ");
                self.expr(out, current, locals, else_branch, false, true);
                out.push_str(" }");
            }
            Expr::Widen { ty, value } | Expr::Convert { ty, value } => {
                let name = if matches!(expr, Expr::Widen { .. }) {
                    "widen"
                } else {
                    "convert"
                };
                write!(out, "{name}<{}>(", primitive_name(*ty)).expect("string writes cannot fail");
                self.expr(out, current, locals, value, false, true);
                out.push(')');
            }
            Expr::ArrayLit { items, .. } => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.expr(out, current, locals, item, false, true);
                }
                out.push(']');
            }
            Expr::Index { array, index } => {
                let wrap = matches!(
                    array.as_ref(),
                    Expr::Binary { .. }
                        | Expr::If { .. }
                        | Expr::Match { .. }
                        | Expr::RecordLit { .. }
                );
                if wrap {
                    out.push('(');
                }
                self.expr(out, current, locals, array, false, true);
                if wrap {
                    out.push(')');
                }
                out.push('[');
                self.expr(out, current, locals, index, false, true);
                out.push(']');
            }
            Expr::RecordLit { ty, fields } => {
                if !allow_record_lit {
                    out.push('(');
                }
                self.qualified(out, current, ty);
                out.push_str(" { ");
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    display_name(out, &field.field);
                    out.push_str(": ");
                    self.expr(out, current, locals, &field.value, false, true);
                }
                out.push_str(" }");
                if !allow_record_lit {
                    out.push(')');
                }
            }
            Expr::Field { record, field } => {
                let wrap = matches!(
                    record.as_ref(),
                    Expr::Binary { .. }
                        | Expr::If { .. }
                        | Expr::Match { .. }
                        | Expr::RecordLit { .. }
                );
                if wrap {
                    out.push('(');
                }
                self.expr(out, current, locals, record, false, true);
                if wrap {
                    out.push(')');
                }
                out.push('.');
                display_name(out, field);
            }
            Expr::Variant {
                ty,
                variant,
                payload,
            } => {
                self.qualified(out, current, ty);
                out.push_str("::");
                display_name(out, variant);
                if let Some(p) = payload {
                    out.push('(');
                    self.expr(out, current, locals, p, false, true);
                    out.push(')');
                }
            }
            Expr::Match { scrutinee, arms } => {
                out.push_str("match ");
                self.expr(out, current, locals, scrutinee, false, false);
                out.push_str(" { ");
                for (i, arm) in arms.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    display_name(out, &arm.variant);
                    let mut arm_locals = locals.clone();
                    if let Some(binding) = &arm.binding {
                        out.push('(');
                        display_name(out, &binding.name);
                        out.push(')');
                        arm_locals.insert(&binding.id, &binding.name);
                    }
                    out.push_str(" => ");
                    self.expr(out, current, &arm_locals, &arm.body, false, true);
                }
                out.push_str(" }");
            }
        }
    }

    fn pred(
        out: &mut String,
        params: &BTreeMap<&str, &str>,
        pred: &Pred,
        allow_result: bool,
        parenthesize_compound: bool,
    ) {
        match pred {
            Pred::Param(id) => {
                let name = params[id.as_str()];
                if allow_result && name == "result" {
                    out.push_str("`result`");
                } else {
                    display_name(out, name);
                }
            }
            Pred::Result => out.push_str("result"),
            Pred::Int { ty, value } => {
                write!(out, "{value}{}", primitive_name(*ty)).expect("string writes cannot fail")
            }
            Pred::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Pred::Unit => out.push_str("()"),
            Pred::Not(inner) => {
                out.push('!');
                Self::pred(out, params, inner, allow_result, true);
            }
            Pred::Implies { left, right } => {
                if parenthesize_compound {
                    out.push('(');
                }
                Self::pred(out, params, left, allow_result, true);
                out.push_str(" ==> ");
                Self::pred(out, params, right, allow_result, true);
                if parenthesize_compound {
                    out.push(')');
                }
            }
            Pred::Binary { op, left, right } => {
                if parenthesize_compound {
                    out.push('(');
                }
                Self::pred(out, params, left, allow_result, true);
                out.push_str(op_symbol(*op));
                Self::pred(out, params, right, allow_result, true);
                if parenthesize_compound {
                    out.push(')');
                }
            }
            Pred::Widen { ty, value } => {
                write!(out, "widen<{}>(", primitive_name(*ty)).expect("string writes cannot fail");
                Self::pred(out, params, value, allow_result, false);
                out.push(')');
            }
        }
    }
    fn render_module_header(&self, out: &mut String, module: &Module) {
        out.push_str("module ");
        display_name(out, &module.name);
        out.push_str(";\n");
        for imported in &module.imports {
            out.push_str("import ");
            display_name(out, self.modules[imported.as_str()]);
            out.push_str(";\n");
        }
    }

    fn render_type(&self, out: &mut String, ty: &TypeDef) {
        out.push_str("type ");
        display_name(out, &ty.name);
        out.push_str(" = ");
        match &ty.l1 {
            None => {
                out.push_str(primitive_name(ty.repr));
                if let Some(bounds) = &ty.bounds {
                    write!(out, " where {} <= value <= {}", bounds.min, bounds.max)
                        .expect("string writes cannot fail");
                }
            }
            Some(L1Type::Record { fields }) => {
                out.push_str("record { ");
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    display_name(out, &field.name);
                    out.push_str(": ");
                    self.ty(out, &ty.module, &field.ty);
                }
                out.push_str(" }");
            }
            Some(L1Type::Array { elem, len }) => {
                out.push_str("array<");
                self.ty(out, &ty.module, elem);
                write!(out, ", {len}>").expect("string writes cannot fail");
            }
            Some(L1Type::Enum { variants }) => {
                out.push_str("enum { ");
                for (i, variant) in variants.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    display_name(out, &variant.name);
                    if let Some(payload) = &variant.payload {
                        out.push('(');
                        self.ty(out, &ty.module, payload);
                        out.push(')');
                    }
                }
                out.push_str(" }");
            }
        }
        out.push_str(";\n");
    }

    fn render_function(&self, out: &mut String, module_id: &str, function: &Function) {
        let mut locals: BTreeMap<_, _> = function
            .params
            .iter()
            .map(|param| (param.id.as_str(), param.name.as_str()))
            .collect();
        out.push_str("fn ");
        display_name(out, &function.name);
        out.push('(');
        for (i, param) in function.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            display_name(out, &param.name);
            out.push_str(": ");
            self.ty(out, module_id, &param.ty);
        }
        out.push_str(") -> ");
        self.ty(out, module_id, &function.result);
        if function.requires.is_empty() && function.ensures.is_empty() {
            out.push_str(" {\n");
        } else {
            out.push('\n');
            for pred in &function.requires {
                out.push_str("    requires ");
                Self::pred(out, &locals, pred, false, false);
                out.push('\n');
            }
            for pred in &function.ensures {
                out.push_str("    ensures ");
                Self::pred(out, &locals, pred, true, false);
                out.push('\n');
            }
            out.push_str("{\n");
        }
        for stmt in &function.body {
            match stmt {
                Stmt::Let { binding, value } => {
                    out.push_str("    let ");
                    display_name(out, &binding.name);
                    out.push_str(": ");
                    self.ty(out, module_id, &binding.ty);
                    out.push_str(" = ");
                    self.expr(out, module_id, &locals, value, false, true);
                    locals.insert(&binding.id, &binding.name);
                    out.push_str(";\n");
                }
                Stmt::ForRange {
                    index,
                    start,
                    end,
                    acc,
                    init,
                    invariant,
                    step,
                } => {
                    out.push_str("    for ");
                    display_name(out, &index.name);
                    out.push_str(": ");
                    self.ty(out, module_id, &index.ty);
                    out.push_str(" in ");
                    self.expr(out, module_id, &locals, start, false, true);
                    out.push_str("..");
                    self.expr(out, module_id, &locals, end, false, true);
                    out.push_str(" acc ");
                    display_name(out, &acc.name);
                    out.push_str(": ");
                    self.ty(out, module_id, &acc.ty);
                    out.push_str(" = ");
                    self.expr(out, module_id, &locals, init, false, false);
                    if let Some(inv) = invariant {
                        let mut inv_locals: BTreeMap<&str, &str> = function
                            .params
                            .iter()
                            .map(|p| (p.id.as_str(), p.name.as_str()))
                            .collect();
                        inv_locals.insert(&index.id, &index.name);
                        inv_locals.insert(&acc.id, &acc.name);
                        out.push_str(" invariant ");
                        Self::pred(out, &inv_locals, inv, false, false);
                    }
                    out.push_str(" {\n        ");
                    let mut step_locals = locals.clone();
                    step_locals.insert(&index.id, &index.name);
                    step_locals.insert(&acc.id, &acc.name);
                    self.expr(out, module_id, &step_locals, step, false, true);
                    out.push_str("\n    }\n");
                    locals.insert(&acc.id, &acc.name);
                }
                Stmt::Return(expr) => {
                    out.push_str("    return ");
                    self.expr(out, module_id, &locals, expr, false, true);
                    out.push_str(";\n");
                }
            }
        }
        out.push_str("}\n");
    }
}

fn op_symbol(op: Op) -> &'static str {
    match op {
        Op::Add => " + ",
        Op::Sub => " - ",
        Op::Mul => " * ",
        Op::Div => " / ",
        Op::Eq => " == ",
        Op::Lt => " < ",
        Op::And => " && ",
        Op::Or => " || ",
    }
}

pub(super) fn render_entity(snapshot: &Snapshot, entity_id: &str) -> Option<String> {
    let program = snapshot.program();
    let renderer = Renderer::from_program(program);
    let mut out = String::new();
    if let Ok(idx) = program
        .modules
        .binary_search_by(|m| m.id.as_str().cmp(entity_id))
    {
        renderer.render_module_header(&mut out, &program.modules[idx]);
        return Some(out.trim_end_matches('\n').to_owned());
    }
    if let Ok(idx) = program
        .types
        .binary_search_by(|t| t.id.as_str().cmp(entity_id))
    {
        renderer.render_type(&mut out, &program.types[idx]);
        return Some(out.trim_end_matches('\n').to_owned());
    }
    if let Ok(idx) = program
        .functions
        .binary_search_by(|f| f.id.as_str().cmp(entity_id))
    {
        let f = &program.functions[idx];
        renderer.render_function(&mut out, &f.module, f);
        return Some(out.trim_end_matches('\n').to_owned());
    }
    None
}

pub(super) fn render_contract_summary(snapshot: &Snapshot, summary: &ContractSummary) -> String {
    let program = snapshot.program();
    let renderer = Renderer::from_program(program);
    let locals: BTreeMap<_, _> = summary
        .params
        .iter()
        .map(|param| (param.id.as_str(), param.name.as_str()))
        .collect();
    let mut out = String::new();
    out.push_str("fn ");
    display_name(&mut out, &summary.name);
    out.push('(');
    for (i, param) in summary.params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        display_name(&mut out, &param.name);
        out.push_str(": ");
        renderer.ty(&mut out, &summary.module, &param.ty);
    }
    out.push_str(") -> ");
    renderer.ty(&mut out, &summary.module, &summary.result);
    for pred in &summary.requires {
        out.push_str("\n    requires ");
        Renderer::pred(&mut out, &locals, pred, false, false);
    }
    for pred in &summary.ensures {
        out.push_str("\n    ensures ");
        Renderer::pred(&mut out, &locals, pred, true, false);
    }
    out
}

pub(super) fn render(snapshot: &Snapshot) -> String {
    let program = snapshot.program();
    let renderer = Renderer::from_program(program);
    // Index members by owner in normalized ID order (avoid rescanning the
    // entire entity collection for each module).
    let mut types: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for ty in &program.types {
        types.entry(&ty.module).or_default().push(ty);
    }
    let mut functions: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for f in &program.functions {
        functions.entry(&f.module).or_default().push(f);
    }

    let mut out = String::new();
    for (index, module) in program.modules.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        renderer.render_module_header(&mut out, module);
        for ty in types.get(module.id.as_str()).into_iter().flatten() {
            out.push('\n');
            renderer.render_type(&mut out, ty);
        }
        for function in functions.get(module.id.as_str()).into_iter().flatten() {
            out.push('\n');
            renderer.render_function(&mut out, &module.id, function);
        }
    }
    out
}
