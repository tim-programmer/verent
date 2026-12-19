use super::{display_name, primitive_name};
use crate::{Expr, Op, Pred, Snapshot, Stmt, TypeRef};
use std::collections::BTreeMap;
use std::fmt::Write;

struct Renderer<'a> {
    modules: BTreeMap<&'a str, &'a str>,
    members: BTreeMap<&'a str, (&'a str, &'a str)>,
}

impl<'a> Renderer<'a> {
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
                self.expr(out, current, locals, left, true);
                out.push_str(op_symbol(*op));
                self.expr(out, current, locals, right, true);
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
                    self.expr(out, current, locals, arg, false);
                }
                out.push(')');
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                out.push_str("if ");
                self.expr(out, current, locals, condition, false);
                out.push_str(" { ");
                self.expr(out, current, locals, then_branch, false);
                out.push_str(" } else { ");
                self.expr(out, current, locals, else_branch, false);
                out.push_str(" }");
            }
            Expr::Widen { ty, value } | Expr::Convert { ty, value } => {
                let name = if matches!(expr, Expr::Widen { .. }) {
                    "widen"
                } else {
                    "convert"
                };
                write!(out, "{name}<{}>(", primitive_name(*ty)).expect("string writes cannot fail");
                self.expr(out, current, locals, value, false);
                out.push(')');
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

pub(super) fn render(snapshot: &Snapshot) -> String {
    let program = snapshot.program();
    let renderer = Renderer {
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
    };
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
        out.push_str("module ");
        display_name(&mut out, &module.name);
        out.push_str(";\n");
        for imported in &module.imports {
            out.push_str("import ");
            display_name(&mut out, renderer.modules[imported.as_str()]);
            out.push_str(";\n");
        }
        for ty in types.get(module.id.as_str()).into_iter().flatten() {
            out.push_str("\ntype ");
            display_name(&mut out, &ty.name);
            write!(out, " = {}", primitive_name(ty.repr)).expect("string writes cannot fail");
            if let Some(bounds) = &ty.bounds {
                write!(out, " where {} <= value <= {}", bounds.min, bounds.max)
                    .expect("string writes cannot fail");
            }
            out.push_str(";\n");
        }
        for function in functions.get(module.id.as_str()).into_iter().flatten() {
            let mut locals: BTreeMap<_, _> = function
                .params
                .iter()
                .map(|param| (param.id.as_str(), param.name.as_str()))
                .collect();
            out.push_str("\nfn ");
            display_name(&mut out, &function.name);
            out.push('(');
            for (i, param) in function.params.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                display_name(&mut out, &param.name);
                out.push_str(": ");
                renderer.ty(&mut out, &module.id, &param.ty);
            }
            out.push_str(") -> ");
            renderer.ty(&mut out, &module.id, &function.result);
            if function.requires.is_empty() && function.ensures.is_empty() {
                out.push_str(" {\n");
            } else {
                out.push('\n');
                for pred in &function.requires {
                    out.push_str("    requires ");
                    Renderer::pred(&mut out, &locals, pred, false, false);
                    out.push('\n');
                }
                for pred in &function.ensures {
                    out.push_str("    ensures ");
                    Renderer::pred(&mut out, &locals, pred, true, false);
                    out.push('\n');
                }
                out.push_str("{\n");
            }
            for stmt in &function.body {
                match stmt {
                    Stmt::Let { binding, value } => {
                        out.push_str("    let ");
                        display_name(&mut out, &binding.name);
                        out.push_str(": ");
                        renderer.ty(&mut out, &module.id, &binding.ty);
                        out.push_str(" = ");
                        renderer.expr(&mut out, &module.id, &locals, value, false);
                        locals.insert(&binding.id, &binding.name);
                    }
                    Stmt::Return(expr) => {
                        out.push_str("    return ");
                        renderer.expr(&mut out, &module.id, &locals, expr, false);
                    }
                }
                out.push_str(";\n");
            }
            out.push_str("}\n");
        }
    }
    out
}
