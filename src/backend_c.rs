//! Checked C11 backend covering schemas 1-4 scalar and L1 constructs (M9).

use crate::model::*;
use crate::snapshot::Snapshot;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq, Eq)]
enum CValType {
    Prim(Primitive),
    Named(String),
    ArrayLit { elem: TypeRef, len: usize },
}

impl CValType {
    fn from_type_ref(ty: &TypeRef) -> Self {
        match ty {
            TypeRef::Primitive(p) => Self::Prim(*p),
            TypeRef::Named(id) => Self::Named(id.clone()),
        }
    }
}

pub fn emit_c(snapshot: &Snapshot) -> Result<String, Diagnostic> {
    let mut emitter = CEmitter::new(snapshot);
    emitter.emit_program(None)
}

pub fn emit_c_harness(snapshot: &Snapshot, function: &str) -> Result<String, Diagnostic> {
    let fn_id = resolve_function_target(snapshot, function)?;
    let mut emitter = CEmitter::new(snapshot);
    emitter.emit_program(Some(&fn_id))
}

fn resolve_function_target(snapshot: &Snapshot, target: &str) -> Result<String, Diagnostic> {
    let program = snapshot.program();
    if program
        .functions
        .binary_search_by(|f| f.id.as_str().cmp(target))
        .is_ok()
    {
        return Ok(target.to_owned());
    }
    if let Some((module, member)) = target.split_once('.') {
        if let Some(id) = snapshot.resolve(module, member) {
            if program
                .functions
                .binary_search_by(|f| f.id.as_str().cmp(id))
                .is_ok()
            {
                return Ok(id.to_owned());
            }
        }
    }
    Err(Diagnostic::new(
        "unknown_reference",
        "/emit_c/function",
        format!("unknown function target {target:?}"),
        Some(target),
    ))
}

struct CEmitter<'a> {
    snapshot: &'a Snapshot,
    types_by_id: BTreeMap<&'a str, &'a TypeDef>,
    funcs_by_id: BTreeMap<&'a str, &'a Function>,
    array_lit_structs: BTreeMap<(String, usize), (TypeRef, String)>,
    tmp_counter: usize,
    out: String,
}

impl<'a> CEmitter<'a> {
    fn new(snapshot: &'a Snapshot) -> Self {
        let program = snapshot.program();
        let types_by_id = program.types.iter().map(|t| (t.id.as_str(), t)).collect();
        let funcs_by_id = program
            .functions
            .iter()
            .map(|f| (f.id.as_str(), f))
            .collect();
        Self {
            snapshot,
            types_by_id,
            funcs_by_id,
            array_lit_structs: BTreeMap::new(),
            tmp_counter: 0,
            out: String::new(),
        }
    }

    fn next_tmp(&mut self, prefix: &str) -> String {
        self.tmp_counter += 1;
        format!("{prefix}_{}", self.tmp_counter)
    }

    fn emit_program(&mut self, harness_fn_id: Option<&str>) -> Result<String, Diagnostic> {
        self.collect_array_lits();
        self.emit_header(harness_fn_id.is_some());
        self.emit_runtime_helpers();
        self.emit_type_defs()?;
        self.emit_function_decls()?;
        if let Some(fn_id) = harness_fn_id {
            self.emit_harness_main(fn_id)?;
        }
        Ok(std::mem::take(&mut self.out))
    }

    fn collect_array_lits(&mut self) {
        let mut stack = Vec::new();
        for f in &self.snapshot.program().functions {
            for stmt in &f.body {
                match stmt {
                    Stmt::Let { value, .. } => stack.push(value),
                    Stmt::ForRange {
                        start,
                        end,
                        init,
                        step,
                        ..
                    } => {
                        stack.extend([start, end, init, step]);
                    }
                    Stmt::Return(expr) => stack.push(expr),
                }
            }
        }
        while let Some(expr) = stack.pop() {
            match expr {
                Expr::Read(_) | Expr::Int { .. } | Expr::Bool(_) | Expr::Unit => {}
                Expr::Binary { left, right, .. }
                | Expr::Index {
                    array: left,
                    index: right,
                } => {
                    stack.push(left);
                    stack.push(right);
                }
                Expr::Call { args, .. } => stack.extend(args.iter()),
                Expr::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    stack.push(condition);
                    stack.push(then_branch);
                    stack.push(else_branch);
                }
                Expr::Widen { value, .. }
                | Expr::Convert { value, .. }
                | Expr::Field { record: value, .. } => stack.push(value),
                Expr::ArrayLit { elem_ty, items } => {
                    let key = (type_ref_key(elem_ty), items.len());
                    if !self.array_lit_structs.contains_key(&key) {
                        let name = format!("verent_arr_{}", self.array_lit_structs.len());
                        self.array_lit_structs.insert(key, (elem_ty.clone(), name));
                    }
                    stack.extend(items.iter());
                }
                Expr::RecordLit { fields, .. } => {
                    for f in fields {
                        stack.push(&f.value);
                    }
                }
                Expr::Variant {
                    payload: Some(p), ..
                } => stack.push(p),
                Expr::Variant { payload: None, .. } => {}
                Expr::Match { scrutinee, arms } => {
                    stack.push(scrutinee);
                    for arm in arms {
                        stack.push(&arm.body);
                    }
                }
            }
        }
    }

    fn emit_header(&mut self, with_stdio: bool) {
        let _ = writeln!(
            self.out,
            "/* Generated by Verent C11 backend (snapshot {}).",
            self.snapshot.hash()
        );
        self.out.push_str(
            " * UNVERIFIED TARGET CONSTRAINTS (UNKNOWN):\n\
             *   - target_abi: host C11 target ABI, pointer width, and struct padding\n\
             *   - endianness: host endianness assumed; no wire-byte serialization performed\n\
             *   - mmio_memory_ordering: volatile MMIO ordering and barriers are unverified\n\
             *   - dma_aliasing: DMA coherency and bus-master aliasing are unverified\n\
             *   - wcet: worst-case execution time is unverified on target silicon\n\
             *   - stack_budget: C stack frame depth and value-copy size are unverified\n\
             *   - compiler_version: requires C11 compiler supporting __extension__ __int128\n\
             */\n",
        );
        self.out.push_str("#include <stdbool.h>\n");
        self.out.push_str("#include <stddef.h>\n");
        self.out.push_str("#include <stdint.h>\n");
        if with_stdio {
            self.out.push_str("#include <inttypes.h>\n");
            self.out.push_str("#include <stdio.h>\n");
            self.out.push_str("#include <stdlib.h>\n");
            self.out.push_str("#include <string.h>\n");
        }
        self.out.push('\n');
    }

    fn emit_runtime_helpers(&mut self) {
        self.out.push_str(
            "__extension__ typedef __int128 verent_i128;\n\
             __extension__ typedef unsigned __int128 verent_u128;\n\n\
             typedef struct { uint8_t dummy; } verent_unit_t;\n\n\
             typedef enum {\n\
                 VERENT_OK = 0,\n\
                 VERENT_FAULT_OVERFLOW = 1,\n\
                 VERENT_FAULT_DIVISION_BY_ZERO = 2,\n\
                 VERENT_FAULT_CONVERSION = 3,\n\
                 VERENT_FAULT_REFINEMENT = 4,\n\
                 VERENT_FAULT_OUT_OF_BOUNDS = 5,\n\
                 VERENT_FAULT_INVARIANT = 6,\n\
                 VERENT_FAULT_LOOP_LIMIT = 7\n\
             } verent_fault_code_t;\n\n\
             typedef struct {\n\
                 verent_fault_code_t code;\n\
                 const char *function;\n\
             } verent_ctx_t;\n\n\
             static inline bool verent_fail(verent_ctx_t *ctx, const char *fn_id, verent_fault_code_t code) {\n\
                 ctx->code = code;\n\
                 ctx->function = fn_id;\n\
                 return false;\n\
             }\n\n",
        );

        let prims = [
            Primitive::U8,
            Primitive::U16,
            Primitive::U32,
            Primitive::U64,
            Primitive::I8,
            Primitive::I16,
            Primitive::I32,
            Primitive::I64,
        ];
        for prim in prims {
            let suffix = prim_suffix(prim);
            let cty = c_prim(prim);
            let (min_expr, max_expr) = c_bounds_exprs(prim);
            let is_signed = matches!(
                prim,
                Primitive::I8 | Primitive::I16 | Primitive::I32 | Primitive::I64
            );
            let wide_ty = if is_signed {
                "verent_i128"
            } else {
                "verent_u128"
            };
            for (op_name, sym) in [("add", "+"), ("sub", "-"), ("mul", "*")] {
                if !is_signed && op_name == "sub" {
                    let _ = writeln!(
                        self.out,
                        "static inline bool verent_sub_{suffix}(verent_ctx_t *ctx, const char *fn_id, {cty} a, {cty} b, {cty} *out) {{\n\
                             if (a < b) {{ return verent_fail(ctx, fn_id, VERENT_FAULT_OVERFLOW); }}\n\
                             *out = ({cty})(a - b);\n\
                             return true;\n\
                         }}"
                    );
                } else if !is_signed {
                    let _ = writeln!(
                        self.out,
                        "static inline bool verent_{op_name}_{suffix}(verent_ctx_t *ctx, const char *fn_id, {cty} a, {cty} b, {cty} *out) {{\n\
                             {wide_ty} r = ({wide_ty})a {sym} ({wide_ty})b;\n\
                             if (r > ({wide_ty})({max_expr})) {{ return verent_fail(ctx, fn_id, VERENT_FAULT_OVERFLOW); }}\n\
                             *out = ({cty})r;\n\
                             return true;\n\
                         }}"
                    );
                } else {
                    let _ = writeln!(
                        self.out,
                        "static inline bool verent_{op_name}_{suffix}(verent_ctx_t *ctx, const char *fn_id, {cty} a, {cty} b, {cty} *out) {{\n\
                             {wide_ty} r = ({wide_ty})a {sym} ({wide_ty})b;\n\
                             if (r < ({wide_ty})({min_expr}) || r > ({wide_ty})({max_expr})) {{ return verent_fail(ctx, fn_id, VERENT_FAULT_OVERFLOW); }}\n\
                             *out = ({cty})r;\n\
                             return true;\n\
                         }}"
                    );
                }
            }
            let min_div_check = if is_signed {
                format!("if (a == ({cty})({min_expr}) && b == ({cty})-1) {{ return verent_fail(ctx, fn_id, VERENT_FAULT_OVERFLOW); }}\n    ")
            } else {
                String::new()
            };
            let _ = writeln!(
                self.out,
                "static inline bool verent_div_{suffix}(verent_ctx_t *ctx, const char *fn_id, {cty} a, {cty} b, {cty} *out) {{\n\
                     if (b == 0) {{ return verent_fail(ctx, fn_id, VERENT_FAULT_DIVISION_BY_ZERO); }}\n\
                     {min_div_check}*out = ({cty})(a / b);\n\
                     return true;\n\
                 }}\n"
            );
        }
    }

    fn emit_type_defs(&mut self) -> Result<(), Diagnostic> {
        // Order TypeDefs topologically so referenced inner types precede outer composites.
        let types = &self.snapshot.program().types;
        let mut degrees: BTreeMap<&str, usize> = types.iter().map(|t| (t.id.as_str(), 0)).collect();
        let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for td in types {
            let mut deps = BTreeSet::new();
            if let Some(l1) = &td.l1 {
                match l1 {
                    L1Type::Record { fields } => {
                        for f in fields {
                            if let TypeRef::Named(dep) = &f.ty {
                                deps.insert(dep.as_str());
                            }
                        }
                    }
                    L1Type::Array { elem, .. } => {
                        if let TypeRef::Named(dep) = elem {
                            deps.insert(dep.as_str());
                        }
                    }
                    L1Type::Enum { variants } => {
                        for v in variants {
                            if let Some(TypeRef::Named(dep)) = &v.payload {
                                deps.insert(dep.as_str());
                            }
                        }
                    }
                }
            }
            for dep in deps {
                *degrees.get_mut(td.id.as_str()).expect("type") += 1;
                dependents.entry(dep).or_default().push(td.id.as_str());
            }
        }
        let mut ready: VecDeque<&str> = degrees
            .iter()
            .filter_map(|(&id, &deg)| (deg == 0).then_some(id))
            .collect();
        let mut ordered = Vec::with_capacity(types.len());
        while let Some(id) = ready.pop_front() {
            ordered.push(id);
            if let Some(children) = dependents.get(id) {
                for child in children {
                    let d = degrees.get_mut(child).expect("type");
                    *d -= 1;
                    if *d == 0 {
                        ready.push_back(child);
                    }
                }
            }
        }

        for id in &ordered {
            let td = self.types_by_id[id];
            match &td.l1 {
                None => {
                    let _ = writeln!(self.out, "typedef {} verent_t_{};", c_prim(td.repr), td.id);
                }
                Some(L1Type::Record { fields }) => {
                    let _ = writeln!(self.out, "typedef struct {{");
                    for f in fields {
                        let _ = writeln!(self.out, "    {} f_{};", self.c_type_ref(&f.ty), f.name);
                    }
                    let _ = writeln!(self.out, "}} verent_t_{};", td.id);
                }
                Some(L1Type::Array { elem, len }) => {
                    let _ = writeln!(
                        self.out,
                        "typedef struct {{ {} items[{len}]; }} verent_t_{};",
                        self.c_type_ref(elem),
                        td.id
                    );
                }
                Some(L1Type::Enum { variants }) => {
                    let _ = writeln!(self.out, "typedef enum {{");
                    for (i, v) in variants.iter().enumerate() {
                        let comma = if i + 1 < variants.len() { "," } else { "" };
                        let _ =
                            writeln!(self.out, "    VERENT_TAG_{}_{} = {i}{comma}", td.id, v.name);
                    }
                    let _ = writeln!(self.out, "}} verent_tag_{};", td.id);
                    let _ = writeln!(self.out, "typedef struct {{");
                    let _ = writeln!(self.out, "    verent_tag_{} tag;", td.id);
                    let _ = writeln!(self.out, "    union {{");
                    self.out.push_str("        uint8_t _unused_unit;\n");
                    for v in variants {
                        if let Some(payload) = &v.payload {
                            let _ = writeln!(
                                self.out,
                                "        {} v_{};",
                                self.c_type_ref(payload),
                                v.name
                            );
                        }
                    }
                    let _ = writeln!(self.out, "    }} data;");
                    let _ = writeln!(self.out, "}} verent_t_{};", td.id);
                }
            }
        }

        // Emit anonymous ArrayLit carrier structs after TypeDefs (they may hold Named types).
        for (elem_ty, struct_name) in self.array_lit_structs.values() {
            let elem_c = self.c_type_ref(elem_ty);
            // Parse len back or look up from key:
            let len = self
                .array_lit_structs
                .iter()
                .find(|(_, (_, n))| n == struct_name)
                .map(|((_, len), _)| *len)
                .expect("array lit len");
            let _ = writeln!(
                self.out,
                "typedef struct {{ {elem_c} items[{len}]; }} {struct_name};"
            );
        }
        self.out.push('\n');

        // Emit equality helpers and runtime validation helpers for every TypeDef in topological order.
        for id in ordered {
            let td = self.types_by_id[id];
            self.emit_type_helpers(td);
        }
        Ok(())
    }

    fn emit_type_helpers(&mut self, td: &TypeDef) {
        let tid = &td.id;
        // Equality helper
        match &td.l1 {
            None => {
                if td.repr == Primitive::Unit {
                    let _ = writeln!(
                        self.out,
                        "static inline bool verent_eq_{tid}(verent_t_{tid} a, verent_t_{tid} b) {{ (void)a; (void)b; return true; }}"
                    );
                } else {
                    let _ = writeln!(
                        self.out,
                        "static inline bool verent_eq_{tid}(verent_t_{tid} a, verent_t_{tid} b) {{ return a == b; }}"
                    );
                }
            }
            Some(L1Type::Record { fields }) => {
                let _ = writeln!(
                    self.out,
                    "static inline bool verent_eq_{tid}(verent_t_{tid} a, verent_t_{tid} b) {{"
                );
                self.out.push_str("    return ");
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(" && ");
                    }
                    let eq_call = self.c_eq_expr(
                        &CValType::from_type_ref(&f.ty),
                        &format!("a.f_{}", f.name),
                        &format!("b.f_{}", f.name),
                    );
                    self.out.push_str(&eq_call);
                }
                self.out.push_str(";\n}\n");
            }
            Some(L1Type::Array { elem, len }) => {
                let eq_call =
                    self.c_eq_expr(&CValType::from_type_ref(elem), "a.items[i]", "b.items[i]");
                let _ = writeln!(
                    self.out,
                    "static inline bool verent_eq_{tid}(verent_t_{tid} a, verent_t_{tid} b) {{\n\
                         for (size_t i = 0; i < {len}; ++i) {{ if (!({eq_call})) return false; }}\n\
                         return true;\n\
                     }}"
                );
            }
            Some(L1Type::Enum { variants }) => {
                let _ = writeln!(
                    self.out,
                    "static inline bool verent_eq_{tid}(verent_t_{tid} a, verent_t_{tid} b) {{\n\
                         if (a.tag != b.tag) return false;\n\
                         switch (a.tag) {{"
                );
                for v in variants {
                    let _ = writeln!(self.out, "        case VERENT_TAG_{tid}_{}:", v.name);
                    if let Some(payload) = &v.payload {
                        let eq_call = self.c_eq_expr(
                            &CValType::from_type_ref(payload),
                            &format!("a.data.v_{}", v.name),
                            &format!("b.data.v_{}", v.name),
                        );
                        let _ = writeln!(self.out, "            return {eq_call};");
                    } else {
                        self.out.push_str("            return true;\n");
                    }
                }
                self.out.push_str("    }\n    return false;\n}\n");
            }
        }

        // Validation helper (bounds + nested L1 invariants)
        let _ = writeln!(
            self.out,
            "static inline bool verent_check_{tid}(verent_ctx_t *ctx, const char *fn_id, verent_t_{tid} val) {{"
        );
        match &td.l1 {
            None => {
                if let Some(bounds) = &td.bounds {
                    let (pmin, pmax) = td.repr.integer_bounds().expect("integer bounds");
                    let min = bounds.min.parse::<i128>().expect("valid min");
                    let max = bounds.max.parse::<i128>().expect("valid max");
                    let mut conds = Vec::new();
                    if min > pmin {
                        conds.push(format!("val < {}", c_int_literal(td.repr, min)));
                    }
                    if max < pmax {
                        conds.push(format!("val > {}", c_int_literal(td.repr, max)));
                    }
                    if conds.is_empty() {
                        self.out
                            .push_str("    (void)ctx; (void)fn_id; (void)val;\n");
                    } else {
                        let _ = writeln!(
                            self.out,
                            "    if ({}) {{ return verent_fail(ctx, fn_id, VERENT_FAULT_REFINEMENT); }}",
                            conds.join(" || ")
                        );
                    }
                } else {
                    self.out
                        .push_str("    (void)ctx; (void)fn_id; (void)val;\n");
                }
            }
            Some(L1Type::Record { fields }) => {
                let mut used = false;
                for f in fields {
                    if let TypeRef::Named(sub) = &f.ty {
                        used = true;
                        let _ = writeln!(
                            self.out,
                            "    if (!verent_check_{sub}(ctx, fn_id, val.f_{})) return false;",
                            f.name
                        );
                    }
                }
                if !used {
                    self.out
                        .push_str("    (void)ctx; (void)fn_id; (void)val;\n");
                }
            }
            Some(L1Type::Array { elem, len }) => {
                if let TypeRef::Named(sub) = elem {
                    let _ = writeln!(
                        self.out,
                        "    for (size_t i = 0; i < {len}; ++i) {{ if (!verent_check_{sub}(ctx, fn_id, val.items[i])) return false; }}"
                    );
                } else {
                    self.out
                        .push_str("    (void)ctx; (void)fn_id; (void)val;\n");
                }
            }
            Some(L1Type::Enum { variants }) => {
                if variants
                    .iter()
                    .any(|v| matches!(v.payload, Some(TypeRef::Named(_))))
                {
                    self.out.push_str("    switch (val.tag) {\n");
                    for v in variants {
                        if let Some(TypeRef::Named(sub)) = &v.payload {
                            let _ = writeln!(
                                self.out,
                                "        case VERENT_TAG_{tid}_{}: return verent_check_{sub}(ctx, fn_id, val.data.v_{});",
                                v.name, v.name
                            );
                        }
                    }
                    self.out.push_str("        default: break;\n    }\n");
                } else {
                    self.out
                        .push_str("    (void)ctx; (void)fn_id; (void)val;\n");
                }
            }
        }
        self.out.push_str("    return true;\n}\n\n");
    }

    fn emit_function_decls(&mut self) -> Result<(), Diagnostic> {
        // Order functions callees-before-callers.
        let functions = &self.snapshot.program().functions;
        let mut in_degree: BTreeMap<&str, usize> =
            functions.iter().map(|f| (f.id.as_str(), 0)).collect();
        let mut callers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for f in functions {
            let mut callees = BTreeSet::new();
            for edge in self.snapshot.dependencies(&f.id) {
                if edge.kind == EdgeKind::Call {
                    let target_id = self.funcs_by_id[edge.target.as_str()].id.as_str();
                    if callees.insert(target_id) {
                        *in_degree.get_mut(f.id.as_str()).expect("fn") += 1;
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
                    let d = in_degree.get_mut(parent).expect("fn");
                    *d -= 1;
                    if *d == 0 {
                        ready.push_back(parent);
                    }
                }
            }
        }

        for id in order {
            let func = self.funcs_by_id[id];
            self.emit_function(func)?;
        }
        Ok(())
    }

    fn emit_function(&mut self, func: &Function) -> Result<(), Diagnostic> {
        let ret_c = self.c_type_ref(&func.result);
        let _ = write!(self.out, "bool verent_fn_{}(verent_ctx_t *ctx", func.id);
        for p in &func.params {
            let _ = write!(self.out, ", {} v_{}", self.c_type_ref(&p.ty), p.id);
        }
        let _ = writeln!(self.out, ", {ret_c} *out) {{");
        self.out.push_str("    (void)ctx;\n");

        let mut locals: BTreeMap<String, CValType> = BTreeMap::new();
        for p in &func.params {
            locals.insert(p.id.clone(), CValType::from_type_ref(&p.ty));
            let _ = writeln!(self.out, "    (void)v_{};", p.id);
            if let TypeRef::Named(tid) = &p.ty {
                let _ = writeln!(
                    self.out,
                    "    if (!verent_check_{tid}(ctx, \"{}\", v_{})) return false;",
                    func.id, p.id
                );
            }
        }

        for stmt in &func.body {
            match stmt {
                Stmt::Let { binding, value } => {
                    let rhs_var = self.next_tmp("letv");
                    let rhs_ty =
                        self.emit_expr(func, value, &locals, &rhs_var, Some(&binding.ty), "    ")?;
                    let c_ty = self.c_type_ref(&binding.ty);
                    let _ = writeln!(self.out, "    {c_ty} v_{};", binding.id);
                    self.emit_coerce_assign(
                        &format!("v_{}", binding.id),
                        &binding.ty,
                        &rhs_var,
                        &rhs_ty,
                        "    ",
                    );
                    let _ = writeln!(self.out, "    (void)v_{};", binding.id);
                    if let TypeRef::Named(tid) = &binding.ty {
                        let _ = writeln!(
                            self.out,
                            "    if (!verent_check_{tid}(ctx, \"{}\", v_{})) return false;",
                            func.id, binding.id
                        );
                    }
                    locals.insert(binding.id.clone(), CValType::from_type_ref(&binding.ty));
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
                    let idx_prim = self.resolve_primitive(&index.ty);
                    let idx_c = self.c_type_ref(&index.ty);
                    let start_var = self.next_tmp("fstart");
                    self.emit_expr(func, start, &locals, &start_var, Some(&index.ty), "    ")?;
                    if let TypeRef::Named(tid) = &index.ty {
                        let _ = writeln!(
                            self.out,
                            "    if (!verent_check_{tid}(ctx, \"{}\", {start_var})) return false;",
                            func.id
                        );
                    }
                    let end_var = self.next_tmp("fend");
                    self.emit_expr(func, end, &locals, &end_var, Some(&index.ty), "    ")?;
                    if let TypeRef::Named(tid) = &index.ty {
                        let _ = writeln!(
                            self.out,
                            "    if (!verent_check_{tid}(ctx, \"{}\", {end_var})) return false;",
                            func.id
                        );
                    }
                    let _ = writeln!(
                        self.out,
                        "    if ({start_var} > {end_var} || ((verent_i128){end_var} - (verent_i128){start_var}) > {MAX_LOOP_ITERS}) return verent_fail(ctx, \"{}\", VERENT_FAULT_LOOP_LIMIT);",
                        func.id
                    );
                    let init_var = self.next_tmp("finit");
                    let init_ty =
                        self.emit_expr(func, init, &locals, &init_var, Some(&acc.ty), "    ")?;
                    let acc_c = self.c_type_ref(&acc.ty);
                    let _ = writeln!(self.out, "    {acc_c} v_{};", acc.id);
                    self.emit_coerce_assign(
                        &format!("v_{}", acc.id),
                        &acc.ty,
                        &init_var,
                        &init_ty,
                        "    ",
                    );
                    if let TypeRef::Named(tid) = &acc.ty {
                        let _ = writeln!(
                            self.out,
                            "    if (!verent_check_{tid}(ctx, \"{}\", v_{})) return false;",
                            func.id, acc.id
                        );
                    }

                    let mut loop_locals = locals.clone();
                    loop_locals.insert(index.id.clone(), CValType::Prim(idx_prim));
                    loop_locals.insert(acc.id.clone(), CValType::from_type_ref(&acc.ty));

                    let _ = writeln!(
                        self.out,
                        "    for ({idx_c} v_{} = {start_var}; ; ) {{",
                        index.id
                    );
                    if let Some(inv) = invariant {
                        let inv_var = self.next_tmp("inv");
                        self.emit_pred(func, inv, &loop_locals, &inv_var, "        ")?;
                        let _ = writeln!(
                            self.out,
                            "        if (!{inv_var}) return verent_fail(ctx, \"{}\", VERENT_FAULT_INVARIANT);",
                            func.id
                        );
                    }
                    let _ = writeln!(self.out, "        if (v_{} == {end_var}) break;", index.id);
                    let step_var = self.next_tmp("fstep");
                    let step_ty = self.emit_expr(
                        func,
                        step,
                        &loop_locals,
                        &step_var,
                        Some(&acc.ty),
                        "        ",
                    )?;
                    let _ = writeln!(self.out, "        {acc_c} next_{};", acc.id);
                    self.emit_coerce_assign(
                        &format!("next_{}", acc.id),
                        &acc.ty,
                        &step_var,
                        &step_ty,
                        "        ",
                    );
                    if let TypeRef::Named(tid) = &acc.ty {
                        let _ = writeln!(
                            self.out,
                            "        if (!verent_check_{tid}(ctx, \"{}\", next_{})) return false;",
                            func.id, acc.id
                        );
                    }
                    let _ = writeln!(self.out, "        v_{} = next_{};", acc.id, acc.id);
                    let _ = writeln!(
                        self.out,
                        "        v_{} = ({idx_c})(v_{} + 1);",
                        index.id, index.id
                    );
                    self.out.push_str("    }\n");
                    locals.insert(acc.id.clone(), CValType::from_type_ref(&acc.ty));
                }
                Stmt::Return(expr) => {
                    let ret_var = self.next_tmp("ret");
                    let ret_ty =
                        self.emit_expr(func, expr, &locals, &ret_var, Some(&func.result), "    ")?;
                    self.emit_coerce_assign("*out", &func.result, &ret_var, &ret_ty, "    ");
                    if let TypeRef::Named(tid) = &func.result {
                        let _ = writeln!(
                            self.out,
                            "    if (!verent_check_{tid}(ctx, \"{}\", *out)) return false;",
                            func.id
                        );
                    }
                    self.out.push_str("    return true;\n");
                }
            }
        }
        self.out.push_str("}\n\n");
        Ok(())
    }

    fn emit_expr(
        &mut self,
        func: &Function,
        expr: &Expr,
        locals: &BTreeMap<String, CValType>,
        dest: &str,
        expected: Option<&TypeRef>,
        indent: &str,
    ) -> Result<CValType, Diagnostic> {
        let inferred_ty = self.infer_expr_type(expr, locals, expected);
        let c_ty = self.c_val_type(&inferred_ty);
        match expr {
            Expr::Read(id) => {
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = v_{id};");
            }
            Expr::Int { ty, value } => {
                let val: i128 = value.parse().expect("validated literal");
                let lit = c_int_literal(*ty, val);
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = {lit};");
            }
            Expr::Bool(b) => {
                let _ = writeln!(
                    self.out,
                    "{indent}{c_ty} {dest} = {};",
                    if *b { "true" } else { "false" }
                );
            }
            Expr::Unit => {
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = {{0}};");
            }
            Expr::Binary { op, left, right } => {
                let _ = writeln!(self.out, "{indent}{c_ty} {dest};");
                match op {
                    Op::And => {
                        let lvar = self.next_tmp("andl");
                        self.emit_expr(func, left, locals, &lvar, None, indent)?;
                        let _ = writeln!(self.out, "{indent}if (!{lvar}) {{");
                        let _ = writeln!(self.out, "{indent}    {dest} = false;");
                        let _ = writeln!(self.out, "{indent}}} else {{");
                        let rvar = self.next_tmp("andr");
                        let inner_indent = format!("{indent}    ");
                        self.emit_expr(func, right, locals, &rvar, None, &inner_indent)?;
                        let _ = writeln!(self.out, "{indent}    {dest} = {rvar};");
                        let _ = writeln!(self.out, "{indent}}}");
                    }
                    Op::Or => {
                        let lvar = self.next_tmp("orl");
                        self.emit_expr(func, left, locals, &lvar, None, indent)?;
                        let _ = writeln!(self.out, "{indent}if ({lvar}) {{");
                        let _ = writeln!(self.out, "{indent}    {dest} = true;");
                        let _ = writeln!(self.out, "{indent}}} else {{");
                        let rvar = self.next_tmp("orr");
                        let inner_indent = format!("{indent}    ");
                        self.emit_expr(func, right, locals, &rvar, None, &inner_indent)?;
                        let _ = writeln!(self.out, "{indent}    {dest} = {rvar};");
                        let _ = writeln!(self.out, "{indent}}}");
                    }
                    Op::Eq => {
                        let lt = self.infer_expr_type(left, locals, None);
                        let rt = self.infer_expr_type(right, locals, None);
                        let unified = self.unify_c_types(&lt, &rt);
                        let exp_ref = match &unified {
                            CValType::Prim(p) => Some(TypeRef::Primitive(*p)),
                            CValType::Named(id) => Some(TypeRef::Named(id.clone())),
                            CValType::ArrayLit { .. } => None,
                        };
                        let lvar = self.next_tmp("eql");
                        let l_actual =
                            self.emit_expr(func, left, locals, &lvar, exp_ref.as_ref(), indent)?;
                        let rvar = self.next_tmp("eqr");
                        let _ =
                            self.emit_expr(func, right, locals, &rvar, exp_ref.as_ref(), indent)?;
                        let eq_expr = if matches!(unified, CValType::ArrayLit { .. }) {
                            let CValType::ArrayLit { len, .. } = &l_actual else {
                                unreachable!()
                            };
                            let elem_c = match &l_actual {
                                CValType::ArrayLit { elem, .. } => CValType::from_type_ref(elem),
                                _ => unreachable!(),
                            };
                            let flag = self.next_tmp("arreq");
                            let _ = writeln!(self.out, "{indent}bool {flag} = true;");
                            let _ = writeln!(
                                self.out,
                                "{indent}for (size_t i = 0; i < {len}; ++i) {{ if (!({})) {{ {flag} = false; break; }} }}",
                                self.c_eq_expr(&elem_c, &format!("{lvar}.items[i]"), &format!("{rvar}.items[i]"))
                            );
                            flag
                        } else {
                            self.c_eq_expr(&unified, &lvar, &rvar)
                        };
                        let _ = writeln!(self.out, "{indent}{dest} = {eq_expr};");
                    }
                    Op::Lt | Op::Add | Op::Sub | Op::Mul | Op::Div => {
                        let lvar = self.next_tmp("binl");
                        let lt = self.emit_expr(func, left, locals, &lvar, None, indent)?;
                        let rvar = self.next_tmp("binr");
                        self.emit_expr(func, right, locals, &rvar, None, indent)?;
                        let prim = self.c_val_to_prim(&lt);
                        let suffix = prim_suffix(prim);
                        match op {
                            Op::Lt => {
                                let _ = writeln!(self.out, "{indent}{dest} = ({lvar} < {rvar});");
                            }
                            Op::Add | Op::Sub | Op::Mul | Op::Div => {
                                let op_name = match op {
                                    Op::Add => "add",
                                    Op::Sub => "sub",
                                    Op::Mul => "mul",
                                    Op::Div => "div",
                                    _ => unreachable!(),
                                };
                                let _ = writeln!(
                                    self.out,
                                    "{indent}if (!verent_{op_name}_{suffix}(ctx, \"{}\", {lvar}, {rvar}, &{dest})) return false;",
                                    func.id
                                );
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
            Expr::Call {
                function: callee_id,
                args,
            } => {
                let callee = self.funcs_by_id[callee_id.as_str()];
                let mut arg_vars = Vec::with_capacity(args.len());
                for (arg, param) in args.iter().zip(&callee.params) {
                    let avar = self.next_tmp("arg");
                    let aty = self.emit_expr(func, arg, locals, &avar, Some(&param.ty), indent)?;
                    let c_param = self.c_type_ref(&param.ty);
                    let passed = self.next_tmp("pass");
                    let _ = writeln!(self.out, "{indent}{c_param} {passed};");
                    self.emit_coerce_assign(&passed, &param.ty, &avar, &aty, indent);
                    arg_vars.push(passed);
                }
                let _ = writeln!(self.out, "{indent}{c_ty} {dest};");
                let _ = write!(self.out, "{indent}if (!verent_fn_{callee_id}(ctx");
                for avar in &arg_vars {
                    let _ = write!(self.out, ", {avar}");
                }
                let _ = writeln!(self.out, ", &{dest})) return false;");
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cvar = self.next_tmp("cond");
                self.emit_expr(func, condition, locals, &cvar, None, indent)?;
                let _ = writeln!(self.out, "{indent}{c_ty} {dest};");
                let _ = writeln!(self.out, "{indent}if ({cvar}) {{");
                let inner_indent = format!("{indent}    ");
                let tvar = self.next_tmp("thenv");
                let branch_expected = match &inferred_ty {
                    CValType::Prim(p) => Some(TypeRef::Primitive(*p)),
                    CValType::Named(id) => Some(TypeRef::Named(id.clone())),
                    CValType::ArrayLit { .. } => expected.cloned(),
                };
                let tty = self.emit_expr(
                    func,
                    then_branch,
                    locals,
                    &tvar,
                    branch_expected.as_ref(),
                    &inner_indent,
                )?;
                self.emit_coerce_assign_val(dest, &inferred_ty, &tvar, &tty, &inner_indent);
                let _ = writeln!(self.out, "{indent}}} else {{");
                let evar = self.next_tmp("elsev");
                let ety = self.emit_expr(
                    func,
                    else_branch,
                    locals,
                    &evar,
                    branch_expected.as_ref(),
                    &inner_indent,
                )?;
                self.emit_coerce_assign_val(dest, &inferred_ty, &evar, &ety, &inner_indent);
                let _ = writeln!(self.out, "{indent}}}");
            }
            Expr::Widen { value, .. } => {
                let sval = self.next_tmp("widen");
                self.emit_expr(func, value, locals, &sval, None, indent)?;
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = ({c_ty}){sval};");
            }
            Expr::Convert { ty, value } => {
                let sval = self.next_tmp("conv");
                let st = self.emit_expr(func, value, locals, &sval, None, indent)?;
                let src_prim = self.c_val_to_prim(&st);
                let (smin, smax) = src_prim.integer_bounds().expect("integer bounds");
                let (tmin, tmax) = ty.integer_bounds().expect("integer bounds");
                let (min_expr, max_expr) = c_bounds_exprs(*ty);
                let mut conds = Vec::new();
                if smin < tmin {
                    conds.push(format!("(verent_i128){sval} < (verent_i128)({min_expr})"));
                }
                if smax > tmax {
                    conds.push(format!("(verent_i128){sval} > (verent_i128)({max_expr})"));
                }
                if !conds.is_empty() {
                    let _ = writeln!(
                        self.out,
                        "{indent}if ({}) return verent_fail(ctx, \"{}\", VERENT_FAULT_CONVERSION);",
                        conds.join(" || "),
                        func.id
                    );
                }
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = ({c_ty}){sval};");
            }
            Expr::ArrayLit { elem_ty, items } => {
                let mut item_vars = Vec::with_capacity(items.len());
                for item in items {
                    let ivar = self.next_tmp("aitem");
                    let ity = self.emit_expr(func, item, locals, &ivar, Some(elem_ty), indent)?;
                    let c_elem = self.c_type_ref(elem_ty);
                    let dst_item = self.next_tmp("acast");
                    let _ = writeln!(self.out, "{indent}{c_elem} {dst_item};");
                    self.emit_coerce_assign(&dst_item, elem_ty, &ivar, &ity, indent);
                    item_vars.push(dst_item);
                }
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = {{0}};");
                for (i, iv) in item_vars.iter().enumerate() {
                    let _ = writeln!(self.out, "{indent}{dest}.items[{i}] = {iv};");
                }
            }
            Expr::Index { array, index } => {
                let avar = self.next_tmp("arr");
                let aty = self.emit_expr(func, array, locals, &avar, None, indent)?;
                let len = match &aty {
                    CValType::Named(tid) => match &self.types_by_id[tid.as_str()].l1 {
                        Some(L1Type::Array { len, .. }) => *len,
                        _ => unreachable!("validated array"),
                    },
                    CValType::ArrayLit { len, .. } => *len,
                    CValType::Prim(_) => unreachable!("validated array"),
                };
                let ivar = self.next_tmp("idx");
                let ity = self.emit_expr(func, index, locals, &ivar, None, indent)?;
                let idx_prim = self.c_val_to_prim(&ity);
                if matches!(
                    idx_prim,
                    Primitive::I8 | Primitive::I16 | Primitive::I32 | Primitive::I64
                ) {
                    let _ = writeln!(
                        self.out,
                        "{indent}if ((verent_i128){ivar} < 0 || (verent_i128){ivar} >= {len}) return verent_fail(ctx, \"{}\", VERENT_FAULT_OUT_OF_BOUNDS);",
                        func.id
                    );
                } else {
                    let _ = writeln!(
                        self.out,
                        "{indent}if ((verent_u128){ivar} >= {len}) return verent_fail(ctx, \"{}\", VERENT_FAULT_OUT_OF_BOUNDS);",
                        func.id
                    );
                }
                let _ = writeln!(
                    self.out,
                    "{indent}{c_ty} {dest} = {avar}.items[(size_t){ivar}];"
                );
            }
            Expr::RecordLit { ty, fields } => {
                let L1Type::Record { fields: def_fields } = self.types_by_id[ty.as_str()]
                    .l1
                    .as_ref()
                    .expect("validated record")
                else {
                    unreachable!("validated record")
                };
                let def_map: BTreeMap<&str, &TypeRef> = def_fields
                    .iter()
                    .map(|f| (f.name.as_str(), &f.ty))
                    .collect();
                let mut fvars = Vec::with_capacity(fields.len());
                for finit in fields {
                    let fref = def_map[finit.field.as_str()];
                    let fvar = self.next_tmp("rfld");
                    let fty =
                        self.emit_expr(func, &finit.value, locals, &fvar, Some(fref), indent)?;
                    let c_f = self.c_type_ref(fref);
                    let cast_var = self.next_tmp("rcast");
                    let _ = writeln!(self.out, "{indent}{c_f} {cast_var};");
                    self.emit_coerce_assign(&cast_var, fref, &fvar, &fty, indent);
                    fvars.push((&finit.field, cast_var));
                }
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = {{0}};");
                for (fname, fvar) in fvars {
                    let _ = writeln!(self.out, "{indent}{dest}.f_{fname} = {fvar};");
                }
            }
            Expr::Field { record, field } => {
                let rvar = self.next_tmp("rec");
                self.emit_expr(func, record, locals, &rvar, None, indent)?;
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = {rvar}.f_{field};");
            }
            Expr::Variant {
                ty,
                variant,
                payload,
            } => {
                let L1Type::Enum { variants } = self.types_by_id[ty.as_str()]
                    .l1
                    .as_ref()
                    .expect("validated enum")
                else {
                    unreachable!("validated enum")
                };
                let p_ref = variants
                    .iter()
                    .find(|v| v.name == *variant)
                    .expect("validated variant")
                    .payload
                    .as_ref();
                let pvar = if let (Some(pexpr), Some(pref)) = (payload, p_ref) {
                    let pv = self.next_tmp("vpay");
                    let pty = self.emit_expr(func, pexpr, locals, &pv, Some(pref), indent)?;
                    let c_p = self.c_type_ref(pref);
                    let cast_p = self.next_tmp("vpcast");
                    let _ = writeln!(self.out, "{indent}{c_p} {cast_p};");
                    self.emit_coerce_assign(&cast_p, pref, &pv, &pty, indent);
                    Some(cast_p)
                } else {
                    None
                };
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = {{0}};");
                let _ = writeln!(self.out, "{indent}{dest}.tag = VERENT_TAG_{ty}_{variant};");
                if let Some(pv) = pvar {
                    let _ = writeln!(self.out, "{indent}{dest}.data.v_{variant} = {pv};");
                }
            }
            Expr::Match { scrutinee, arms } => {
                let svar = self.next_tmp("scrut");
                let st = self.emit_expr(func, scrutinee, locals, &svar, None, indent)?;
                let CValType::Named(enum_id) = st else {
                    unreachable!("validated enum")
                };
                let _ = writeln!(self.out, "{indent}{c_ty} {dest};");
                let _ = writeln!(self.out, "{indent}switch ({svar}.tag) {{");
                let branch_expected = match &inferred_ty {
                    CValType::Prim(p) => Some(TypeRef::Primitive(*p)),
                    CValType::Named(id) => Some(TypeRef::Named(id.clone())),
                    CValType::ArrayLit { .. } => expected.cloned(),
                };
                for arm in arms {
                    let _ = writeln!(
                        self.out,
                        "{indent}    case VERENT_TAG_{enum_id}_{}: {{",
                        arm.variant
                    );
                    let arm_indent = format!("{indent}        ");
                    let mut arm_locals = locals.clone();
                    if let Some(binding) = &arm.binding {
                        let b_c = self.c_type_ref(&binding.ty);
                        let _ = writeln!(
                            self.out,
                            "{arm_indent}{b_c} v_{} = {svar}.data.v_{};\n{arm_indent}(void)v_{};",
                            binding.id, arm.variant, binding.id
                        );
                        arm_locals.insert(binding.id.clone(), CValType::from_type_ref(&binding.ty));
                    }
                    let avar = self.next_tmp("marm");
                    let aty = self.emit_expr(
                        func,
                        &arm.body,
                        &arm_locals,
                        &avar,
                        branch_expected.as_ref(),
                        &arm_indent,
                    )?;
                    self.emit_coerce_assign_val(dest, &inferred_ty, &avar, &aty, &arm_indent);
                    let _ = writeln!(self.out, "{arm_indent}break;");
                    let _ = writeln!(self.out, "{indent}    }}");
                }
                let _ = writeln!(
                    self.out,
                    "{indent}    default: return verent_fail(ctx, \"{}\", VERENT_FAULT_REFINEMENT);",
                    func.id
                );
                let _ = writeln!(self.out, "{indent}}}");
            }
        }
        Ok(inferred_ty)
    }

    fn emit_pred(
        &mut self,
        func: &Function,
        pred: &Pred,
        locals: &BTreeMap<String, CValType>,
        dest: &str,
        indent: &str,
    ) -> Result<CValType, Diagnostic> {
        let inferred = Self::infer_pred_type(pred, locals);
        let c_ty = self.c_val_type(&inferred);
        match pred {
            Pred::Param(id) => {
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = v_{id};");
            }
            Pred::Result => {
                unreachable!("invariant predicates do not reference result")
            }
            Pred::Int { ty, value } => {
                let val: i128 = value.parse().expect("validated literal");
                let _ = writeln!(
                    self.out,
                    "{indent}{c_ty} {dest} = {};",
                    c_int_literal(*ty, val)
                );
            }
            Pred::Bool(b) => {
                let _ = writeln!(
                    self.out,
                    "{indent}{c_ty} {dest} = {};",
                    if *b { "true" } else { "false" }
                );
            }
            Pred::Unit => {
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = {{0}};");
            }
            Pred::Not(inner) => {
                let ivar = self.next_tmp("pnot");
                self.emit_pred(func, inner, locals, &ivar, indent)?;
                let _ = writeln!(self.out, "{indent}bool {dest} = !{ivar};");
            }
            Pred::Implies { left, right } => {
                let lvar = self.next_tmp("pimpl");
                self.emit_pred(func, left, locals, &lvar, indent)?;
                let _ = writeln!(self.out, "{indent}bool {dest};");
                let _ = writeln!(self.out, "{indent}if (!{lvar}) {{");
                let _ = writeln!(self.out, "{indent}    {dest} = true;");
                let _ = writeln!(self.out, "{indent}}} else {{");
                let rvar = self.next_tmp("pimpr");
                let inner_indent = format!("{indent}    ");
                self.emit_pred(func, right, locals, &rvar, &inner_indent)?;
                let _ = writeln!(self.out, "{indent}    {dest} = {rvar};");
                let _ = writeln!(self.out, "{indent}}}");
            }
            Pred::Binary { op, left, right } => {
                let _ = writeln!(self.out, "{indent}{c_ty} {dest};");
                match op {
                    Op::And => {
                        let lvar = self.next_tmp("pandl");
                        self.emit_pred(func, left, locals, &lvar, indent)?;
                        let _ = writeln!(
                            self.out,
                            "{indent}if (!{lvar}) {{ {dest} = false; }} else {{"
                        );
                        let rvar = self.next_tmp("pandr");
                        let inner = format!("{indent}    ");
                        self.emit_pred(func, right, locals, &rvar, &inner)?;
                        let _ = writeln!(self.out, "{indent}    {dest} = {rvar};");
                        let _ = writeln!(self.out, "{indent}}}");
                    }
                    Op::Or => {
                        let lvar = self.next_tmp("porl");
                        self.emit_pred(func, left, locals, &lvar, indent)?;
                        let _ =
                            writeln!(self.out, "{indent}if ({lvar}) {{ {dest} = true; }} else {{");
                        let rvar = self.next_tmp("porr");
                        let inner = format!("{indent}    ");
                        self.emit_pred(func, right, locals, &rvar, &inner)?;
                        let _ = writeln!(self.out, "{indent}    {dest} = {rvar};");
                        let _ = writeln!(self.out, "{indent}}}");
                    }
                    Op::Eq => {
                        let lvar = self.next_tmp("peql");
                        let lt = self.emit_pred(func, left, locals, &lvar, indent)?;
                        let rvar = self.next_tmp("peqr");
                        self.emit_pred(func, right, locals, &rvar, indent)?;
                        let eq = self.c_eq_expr(&lt, &lvar, &rvar);
                        let _ = writeln!(self.out, "{indent}{dest} = {eq};");
                    }
                    Op::Lt | Op::Add | Op::Sub | Op::Mul | Op::Div => {
                        let lvar = self.next_tmp("pbinl");
                        let lt = self.emit_pred(func, left, locals, &lvar, indent)?;
                        let rvar = self.next_tmp("pbinr");
                        self.emit_pred(func, right, locals, &rvar, indent)?;
                        let prim = self.c_val_to_prim(&lt);
                        let suffix = prim_suffix(prim);
                        match op {
                            Op::Lt => {
                                let _ = writeln!(self.out, "{indent}{dest} = ({lvar} < {rvar});");
                            }
                            Op::Add | Op::Sub | Op::Mul | Op::Div => {
                                let op_name = match op {
                                    Op::Add => "add",
                                    Op::Sub => "sub",
                                    Op::Mul => "mul",
                                    Op::Div => "div",
                                    _ => unreachable!(),
                                };
                                // Predicate arithmetic fault inside invariant maps to VERENT_FAULT_INVARIANT.
                                let _ = writeln!(
                                    self.out,
                                    "{indent}if (!verent_{op_name}_{suffix}(ctx, \"{}\", {lvar}, {rvar}, &{dest})) {{ ctx->code = VERENT_FAULT_INVARIANT; return false; }}",
                                    func.id
                                );
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
            Pred::Widen { value, .. } => {
                let sval = self.next_tmp("pwiden");
                self.emit_pred(func, value, locals, &sval, indent)?;
                let _ = writeln!(self.out, "{indent}{c_ty} {dest} = ({c_ty}){sval};");
            }
        }
        Ok(inferred)
    }

    fn emit_coerce_assign(
        &mut self,
        dst: &str,
        expected: &TypeRef,
        src: &str,
        actual: &CValType,
        indent: &str,
    ) {
        self.emit_coerce_assign_val(dst, &CValType::from_type_ref(expected), src, actual, indent);
    }

    fn emit_coerce_assign_val(
        &mut self,
        dst: &str,
        expected: &CValType,
        src: &str,
        actual: &CValType,
        indent: &str,
    ) {
        if let (CValType::Named(arr_id), CValType::ArrayLit { len, .. }) = (expected, actual) {
            let _ = writeln!(
                self.out,
                "{indent}for (size_t i = 0; i < {len}; ++i) {{ {dst}.items[i] = {src}.items[i]; }}"
            );
            let _ = arr_id;
        } else {
            let _ = writeln!(self.out, "{indent}{dst} = {src};");
        }
    }

    fn emit_harness_main(&mut self, fn_id: &str) -> Result<(), Diagnostic> {
        let func = self.funcs_by_id[fn_id];
        for p in &func.params {
            let td_is_l1 = match &p.ty {
                TypeRef::Named(tid) => self.types_by_id[tid.as_str()].l1.is_some(),
                TypeRef::Primitive(_) => false,
            };
            if td_is_l1 {
                return Err(Diagnostic::new(
                    "unsupported",
                    "/emit_c/harness",
                    format!(
                        "C harness CLI driver supports scalar parameters only (parameter {} is L1 composite)",
                        p.name
                    ),
                    Some(fn_id),
                ));
            }
        }

        self.emit_json_printer(&func.result);

        self.out.push_str(
            "static bool verent_parse_i128_arg(const char *s, verent_i128 *out) {\n\
                 if (s == NULL || *s == '\\0') return false;\n\
                 bool neg = false;\n\
                 if (*s == '-') { neg = true; ++s; }\n\
                 if (*s == '\\0') return false;\n\
                 if (s[0] == '0' && s[1] != '\\0') return false;\n\
                 verent_u128 acc = 0;\n\
                 for (const char *p = s; *p != '\\0'; ++p) {\n\
                     if (*p < '0' || *p > '9') return false;\n\
                     if (acc > (((verent_u128)1 << 126) / 10)) return false;\n\
                     acc = acc * 10 + (verent_u128)(*p - '0');\n\
                 }\n\
                 if (neg) {\n\
                     if (acc == 0) return false;\n\
                     *out = -(verent_i128)acc;\n\
                 } else {\n\
                     *out = (verent_i128)acc;\n\
                 }\n\
                 return true;\n\
             }\n\n\
             static const char *verent_fault_name(verent_fault_code_t code) {\n\
                 switch (code) {\n\
                     case VERENT_FAULT_OVERFLOW: return \"overflow\";\n\
                     case VERENT_FAULT_DIVISION_BY_ZERO: return \"division_by_zero\";\n\
                     case VERENT_FAULT_CONVERSION: return \"conversion\";\n\
                     case VERENT_FAULT_REFINEMENT: return \"refinement\";\n\
                     case VERENT_FAULT_OUT_OF_BOUNDS: return \"out_of_bounds\";\n\
                     case VERENT_FAULT_INVARIANT: return \"invariant\";\n\
                     case VERENT_FAULT_LOOP_LIMIT: return \"loop_limit\";\n\
                     default: return \"unknown\";\n\
                 }\n\
             }\n\n",
        );

        self.out.push_str("int main(int argc, char **argv) {\n");
        let expected_argc = func.params.len() + 1;
        let _ = writeln!(
            self.out,
            "    if (argc != {expected_argc}) {{\n\
                 fprintf(stderr, \"{{\\\"code\\\":\\\"arity\\\",\\\"function\\\":\\\"{fn_id}\\\"}}\\n\");\n\
                 return 1;\n\
             }}"
        );
        if func.params.is_empty() {
            self.out.push_str("    (void)argv;\n");
        }
        for (i, p) in func.params.iter().enumerate() {
            let arg_idx = i + 1;
            let prim = self.resolve_primitive(&p.ty);
            let c_p = self.c_type_ref(&p.ty);
            match prim {
                Primitive::Bool => {
                    let _ = writeln!(
                        self.out,
                        "    {c_p} arg_{i} = false;\n\
                         if (strcmp(argv[{arg_idx}], \"true\") == 0) arg_{i} = true;\n\
                         else if (strcmp(argv[{arg_idx}], \"false\") == 0) arg_{i} = false;\n\
                         else {{ fprintf(stderr, \"{{\\\"code\\\":\\\"invalid_literal\\\",\\\"function\\\":\\\"{fn_id}\\\"}}\\n\"); return 1; }}"
                    );
                }
                Primitive::Unit => {
                    let _ = writeln!(
                        self.out,
                        "    if (strcmp(argv[{arg_idx}], \"()\") != 0) {{ fprintf(stderr, \"{{\\\"code\\\":\\\"invalid_literal\\\",\\\"function\\\":\\\"{fn_id}\\\"}}\\n\"); return 1; }}\n\
                         {c_p} arg_{i} = {{0}};"
                    );
                }
                _ => {
                    let (min_expr, max_expr) = c_bounds_exprs(prim);
                    let _ = writeln!(
                        self.out,
                        "    verent_i128 raw_{i} = 0;\n\
                         if (!verent_parse_i128_arg(argv[{arg_idx}], &raw_{i}) || raw_{i} < (verent_i128)({min_expr}) || raw_{i} > (verent_i128)({max_expr})) {{\n\
                             fprintf(stderr, \"{{\\\"code\\\":\\\"invalid_literal\\\",\\\"function\\\":\\\"{fn_id}\\\"}}\\n\");\n\
                             return 1;\n\
                         }}\n\
                         {c_p} arg_{i} = ({c_p})raw_{i};"
                    );
                }
            }
        }
        let ret_c = self.c_type_ref(&func.result);
        let _ = writeln!(
            self.out,
            "    verent_ctx_t ctx = {{ VERENT_OK, \"{fn_id}\" }};\n\
             {ret_c} res;"
        );
        let _ = write!(self.out, "    if (!verent_fn_{fn_id}(&ctx");
        for i in 0..func.params.len() {
            let _ = write!(self.out, ", arg_{i}");
        }
        self.out.push_str(
            ", &res)) {\n\
                 fprintf(stderr, \"{\\\"code\\\":\\\"%s\\\",\\\"function\\\":\\\"%s\\\"}\\n\", verent_fault_name(ctx.code), ctx.function);\n\
                 return 1;\n\
             }\n\
             printf(\"{\\\"value\\\":\");\n\
             verent_print_result(res);\n\
             printf(\"}\\n\");\n\
             return 0;\n\
         }\n",
        );
        Ok(())
    }

    fn emit_json_printer(&mut self, result: &TypeRef) {
        let mut needed: BTreeSet<String> = BTreeSet::new();
        let mut queue = VecDeque::new();
        if let TypeRef::Named(id) = result {
            queue.push_back(id.clone());
        }
        while let Some(id) = queue.pop_front() {
            if !needed.insert(id.clone()) {
                continue;
            }
            if let Some(l1) = &self.types_by_id[id.as_str()].l1 {
                match l1 {
                    L1Type::Record { fields } => {
                        for f in fields {
                            if let TypeRef::Named(sub) = &f.ty {
                                queue.push_back(sub.clone());
                            }
                        }
                    }
                    L1Type::Array { elem, .. } => {
                        if let TypeRef::Named(sub) = elem {
                            queue.push_back(sub.clone());
                        }
                    }
                    L1Type::Enum { variants } => {
                        for v in variants {
                            if let Some(TypeRef::Named(sub)) = &v.payload {
                                queue.push_back(sub.clone());
                            }
                        }
                    }
                }
            }
        }
        self.out.push_str(
            "static inline void verent_print_prim_bool(bool v) { printf(\"{\\\"bool\\\":%s}\", v ? \"true\" : \"false\"); }\n\
             static inline void verent_print_prim_unit(verent_unit_t v) { (void)v; printf(\"\\\"unit\\\"\"); }\n\
             static inline void verent_print_prim_u(const char *ty, uint64_t v) { printf(\"{\\\"int\\\":{\\\"ty\\\":\\\"%s\\\",\\\"value\\\":\\\"%\" PRIu64 \"\\\"}}\", ty, v); }\n\
             static inline void verent_print_prim_i(const char *ty, int64_t v) { printf(\"{\\\"int\\\":{\\\"ty\\\":\\\"%s\\\",\\\"value\\\":\\\"%\" PRId64 \"\\\"}}\", ty, v); }\n\n",
        );

        // Emit printers in topological order (`needed` filtered).
        for td in &self.snapshot.program().types {
            if !needed.contains(&td.id) {
                continue;
            }
            let tid = &td.id;
            let c_t = format!("verent_t_{tid}");
            match &td.l1 {
                None => {
                    let call = self.print_prim_call(td.repr, "v");
                    let _ = writeln!(
                        self.out,
                        "static inline void verent_print_t_{tid}({c_t} v) {{ {call}; }}"
                    );
                }
                Some(L1Type::Record { fields }) => {
                    let _ = writeln!(
                        self.out,
                        "static inline void verent_print_t_{tid}({c_t} v) {{\n\
                             printf(\"{{\\\"record\\\":{{\\\"ty\\\":\\\"{tid}\\\",\\\"fields\\\":[\");"
                    );
                    for (i, f) in fields.iter().enumerate() {
                        if i > 0 {
                            self.out.push_str("    printf(\",\");\n");
                        }
                        let _ = writeln!(self.out, "    printf(\"[\\\"{}\\\",\");", f.name);
                        let pcall = self.print_type_ref_call(&f.ty, &format!("v.f_{}", f.name));
                        let _ = writeln!(self.out, "    {pcall};\n    printf(\"]\");");
                    }
                    self.out.push_str("    printf(\"]}}\");\n}\n");
                }
                Some(L1Type::Array { elem, len }) => {
                    let pcall = self.print_type_ref_call(elem, "v.items[i]");
                    let _ = writeln!(
                        self.out,
                        "static inline void verent_print_t_{tid}({c_t} v) {{\n\
                             printf(\"{{\\\"array\\\":[\");\n\
                             for (size_t i = 0; i < {len}; ++i) {{ if (i > 0) printf(\",\"); {pcall}; }}\n\
                             printf(\"]}}\");\n\
                         }}"
                    );
                }
                Some(L1Type::Enum { variants }) => {
                    let _ = writeln!(
                        self.out,
                        "static inline void verent_print_t_{tid}({c_t} v) {{\n\
                             switch (v.tag) {{"
                    );
                    for v in variants {
                        let _ = writeln!(
                            self.out,
                            "        case VERENT_TAG_{tid}_{}: {{\n\
                                 printf(\"{{\\\"variant\\\":{{\\\"ty\\\":\\\"{tid}\\\",\\\"variant\\\":\\\"{}\\\",\\\"payload\\\":\");",
                            v.name, v.name
                        );
                        if let Some(pt) = &v.payload {
                            let pcall =
                                self.print_type_ref_call(pt, &format!("v.data.v_{}", v.name));
                            let _ = writeln!(self.out, "            {pcall};");
                        } else {
                            self.out.push_str("            printf(\"null\");\n");
                        }
                        self.out.push_str(
                            "            printf(\"}}\");\n            break;\n        }\n",
                        );
                    }
                    self.out.push_str("    }\n}\n");
                }
            }
        }
        let res_c = self.c_type_ref(result);
        let pcall = self.print_type_ref_call(result, "v");
        let _ = writeln!(
            self.out,
            "static inline void verent_print_result({res_c} v) {{ {pcall}; }}\n"
        );
    }

    fn print_prim_call(&self, prim: Primitive, var: &str) -> String {
        match prim {
            Primitive::Bool => format!("verent_print_prim_bool({var})"),
            Primitive::Unit => format!("verent_print_prim_unit({var})"),
            Primitive::U8 | Primitive::U16 | Primitive::U32 | Primitive::U64 => {
                format!(
                    "verent_print_prim_u(\"{}\", (uint64_t){var})",
                    prim_suffix(prim)
                )
            }
            Primitive::I8 | Primitive::I16 | Primitive::I32 | Primitive::I64 => {
                format!(
                    "verent_print_prim_i(\"{}\", (int64_t){var})",
                    prim_suffix(prim)
                )
            }
        }
    }

    fn print_type_ref_call(&self, ty: &TypeRef, var: &str) -> String {
        match ty {
            TypeRef::Primitive(p) => self.print_prim_call(*p, var),
            TypeRef::Named(id) => format!("verent_print_t_{id}({var})"),
        }
    }

    fn resolve_primitive(&self, ty: &TypeRef) -> Primitive {
        match ty {
            TypeRef::Primitive(p) => *p,
            TypeRef::Named(id) => self.types_by_id[id.as_str()].repr,
        }
    }

    fn c_val_to_prim(&self, ty: &CValType) -> Primitive {
        match ty {
            CValType::Prim(p) => *p,
            CValType::Named(id) => self.types_by_id[id.as_str()].repr,
            CValType::ArrayLit { .. } => unreachable!("primitive expected"),
        }
    }

    fn c_type_ref(&self, ty: &TypeRef) -> String {
        match ty {
            TypeRef::Primitive(p) => c_prim(*p).into(),
            TypeRef::Named(id) => format!("verent_t_{id}"),
        }
    }

    fn c_val_type(&self, ty: &CValType) -> String {
        match ty {
            CValType::Prim(p) => c_prim(*p).into(),
            CValType::Named(id) => format!("verent_t_{id}"),
            CValType::ArrayLit { elem, len } => self.array_lit_structs[&(type_ref_key(elem), *len)]
                .1
                .clone(),
        }
    }

    fn c_eq_expr(&self, ty: &CValType, a: &str, b: &str) -> String {
        match ty {
            CValType::Prim(Primitive::Unit) => {
                format!("((void){a}, (void){b}, true)")
            }
            CValType::Prim(_) => format!("({a} == {b})"),
            CValType::Named(id) => format!("verent_eq_{id}({a}, {b})"),
            CValType::ArrayLit { .. } => unreachable!("array lit eq handled in loop"),
        }
    }

    fn unify_c_types(&self, a: &CValType, b: &CValType) -> CValType {
        match (a, b) {
            (CValType::Named(id), CValType::ArrayLit { .. })
            | (CValType::ArrayLit { .. }, CValType::Named(id)) => CValType::Named(id.clone()),
            _ => a.clone(),
        }
    }

    fn infer_expr_type(
        &self,
        expr: &Expr,
        locals: &BTreeMap<String, CValType>,
        expected: Option<&TypeRef>,
    ) -> CValType {
        match expr {
            Expr::Read(id) => locals[id].clone(),
            Expr::Int { ty, .. } => CValType::Prim(*ty),
            Expr::Bool(_) => CValType::Prim(Primitive::Bool),
            Expr::Unit => CValType::Prim(Primitive::Unit),
            Expr::Widen { ty, .. } | Expr::Convert { ty, .. } => CValType::Prim(*ty),
            Expr::Call { function, .. } => {
                CValType::from_type_ref(&self.funcs_by_id[function.as_str()].result)
            }
            Expr::Binary { op, left, right } => match op {
                Op::Eq | Op::Lt | Op::And | Op::Or => CValType::Prim(Primitive::Bool),
                Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let lt = self.infer_expr_type(left, locals, expected);
                    let rt = self.infer_expr_type(right, locals, expected);
                    self.unify_c_types(&lt, &rt)
                }
            },
            Expr::If {
                then_branch,
                else_branch,
                ..
            } => {
                if let Some(exp) = expected {
                    CValType::from_type_ref(exp)
                } else {
                    let tt = self.infer_expr_type(then_branch, locals, None);
                    let et = self.infer_expr_type(else_branch, locals, None);
                    self.unify_c_types(&tt, &et)
                }
            }
            Expr::ArrayLit { elem_ty, items } => CValType::ArrayLit {
                elem: elem_ty.clone(),
                len: items.len(),
            },
            Expr::Index { array, .. } => match self.infer_expr_type(array, locals, None) {
                CValType::Named(tid) => match &self.types_by_id[tid.as_str()].l1 {
                    Some(L1Type::Array { elem, .. }) => CValType::from_type_ref(elem),
                    _ => unreachable!("validated array"),
                },
                CValType::ArrayLit { elem, .. } => CValType::from_type_ref(&elem),
                CValType::Prim(_) => unreachable!("validated array"),
            },
            Expr::RecordLit { ty, .. } | Expr::Variant { ty, .. } => CValType::Named(ty.clone()),
            Expr::Field { record, field } => {
                let CValType::Named(tid) = self.infer_expr_type(record, locals, None) else {
                    unreachable!("validated record")
                };
                let Some(L1Type::Record { fields }) = &self.types_by_id[tid.as_str()].l1 else {
                    unreachable!("validated record")
                };
                let f = fields.iter().find(|f| f.name == *field).expect("field");
                CValType::from_type_ref(&f.ty)
            }
            Expr::Match { scrutinee, arms } => {
                if let Some(exp) = expected {
                    CValType::from_type_ref(exp)
                } else {
                    let CValType::Named(enum_id) = self.infer_expr_type(scrutinee, locals, None)
                    else {
                        unreachable!("validated enum")
                    };
                    let Some(L1Type::Enum { variants }) = &self.types_by_id[enum_id.as_str()].l1
                    else {
                        unreachable!("validated enum")
                    };
                    let mut cur: Option<CValType> = None;
                    for arm in arms {
                        let mut arm_locals = locals.clone();
                        if let Some(b) = &arm.binding {
                            let v = variants
                                .iter()
                                .find(|v| v.name == arm.variant)
                                .expect("var");
                            let pt = v.payload.as_ref().expect("payload");
                            arm_locals.insert(b.id.clone(), CValType::from_type_ref(pt));
                        }
                        let bt = self.infer_expr_type(&arm.body, &arm_locals, None);
                        cur = Some(match cur {
                            None => bt,
                            Some(prev) => self.unify_c_types(&prev, &bt),
                        });
                    }
                    cur.expect("non-empty arms")
                }
            }
        }
    }

    fn infer_pred_type(pred: &Pred, locals: &BTreeMap<String, CValType>) -> CValType {
        match pred {
            Pred::Param(id) => locals[id].clone(),
            Pred::Result => unreachable!("result not allowed in invariant"),
            Pred::Int { ty, .. } => CValType::Prim(*ty),
            Pred::Bool(_) | Pred::Not(_) | Pred::Implies { .. } => CValType::Prim(Primitive::Bool),
            Pred::Unit => CValType::Prim(Primitive::Unit),
            Pred::Widen { ty, .. } => CValType::Prim(*ty),
            Pred::Binary { op, left, .. } => match op {
                Op::Eq | Op::Lt | Op::And | Op::Or => CValType::Prim(Primitive::Bool),
                Op::Add | Op::Sub | Op::Mul | Op::Div => Self::infer_pred_type(left, locals),
            },
        }
    }
}

fn type_ref_key(ty: &TypeRef) -> String {
    match ty {
        TypeRef::Primitive(p) => format!("p:{}", prim_suffix(*p)),
        TypeRef::Named(id) => format!("n:{id}"),
    }
}

fn prim_suffix(prim: Primitive) -> &'static str {
    match prim {
        Primitive::U8 => "u8",
        Primitive::U16 => "u16",
        Primitive::U32 => "u32",
        Primitive::U64 => "u64",
        Primitive::I8 => "i8",
        Primitive::I16 => "i16",
        Primitive::I32 => "i32",
        Primitive::I64 => "i64",
        Primitive::Bool => "bool",
        Primitive::Unit => "unit",
    }
}

fn c_prim(prim: Primitive) -> &'static str {
    match prim {
        Primitive::U8 => "uint8_t",
        Primitive::U16 => "uint16_t",
        Primitive::U32 => "uint32_t",
        Primitive::U64 => "uint64_t",
        Primitive::I8 => "int8_t",
        Primitive::I16 => "int16_t",
        Primitive::I32 => "int32_t",
        Primitive::I64 => "int64_t",
        Primitive::Bool => "bool",
        Primitive::Unit => "verent_unit_t",
    }
}

fn c_bounds_exprs(prim: Primitive) -> (&'static str, &'static str) {
    match prim {
        Primitive::U8 => ("0", "UINT8_MAX"),
        Primitive::U16 => ("0", "UINT16_MAX"),
        Primitive::U32 => ("0", "UINT32_MAX"),
        Primitive::U64 => ("0", "UINT64_MAX"),
        Primitive::I8 => ("INT8_MIN", "INT8_MAX"),
        Primitive::I16 => ("INT16_MIN", "INT16_MAX"),
        Primitive::I32 => ("INT32_MIN", "INT32_MAX"),
        Primitive::I64 => ("INT64_MIN", "INT64_MAX"),
        Primitive::Bool | Primitive::Unit => unreachable!("integer primitive required"),
    }
}

fn c_int_literal(prim: Primitive, val: i128) -> String {
    match prim {
        Primitive::U64 => format!("((uint64_t){val}ULL)"),
        Primitive::I64 => {
            if val == i128::from(i64::MIN) {
                "((int64_t)INT64_MIN)".into()
            } else {
                format!("((int64_t){val}LL)")
            }
        }
        Primitive::I32 => {
            if val == i128::from(i32::MIN) {
                "((int32_t)INT32_MIN)".into()
            } else {
                format!("((int32_t){val})")
            }
        }
        _ => format!("(({}){val})", c_prim(prim)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_source;
    use std::process::Command;

    #[test]
    fn emitted_c11_compiles_cleanly_under_wall_wextra_werror_and_executes() {
        let src = include_str!("../examples/adc_verified.vrn");
        let manifest = include_bytes!("../examples/adc_verified.manifest.json");
        let snap = import_source(src, Some(manifest)).unwrap();

        let lib_c = emit_c(&snap).unwrap();
        assert!(lib_c.contains("UNVERIFIED TARGET CONSTRAINTS"));
        assert!(lib_c.contains("wcet:"));

        let harness_c = emit_c_harness(&snap, "metrology.adc_to_mv").unwrap();
        let dir = std::env::temp_dir().join(format!("verent_c11_unit_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lib_path = dir.join("lib.c");
        let lib_obj = dir.join("lib.o");
        let bin_c = dir.join("main.c");
        let bin_exe = dir.join("main");
        std::fs::write(&lib_path, &lib_c).unwrap();
        std::fs::write(&bin_c, harness_c).unwrap();

        let status = Command::new("cc")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-c"])
            .arg(&lib_path)
            .arg("-o")
            .arg(&lib_obj)
            .status()
            .unwrap();
        assert!(status.success(), "lib.c failed strict C11 compile");

        let status = Command::new("cc")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
            .arg(&bin_c)
            .arg("-o")
            .arg(&bin_exe)
            .status()
            .unwrap();
        assert!(status.success(), "main.c failed strict C11 compile");

        let out_ok = Command::new(&bin_exe).arg("4095").output().unwrap();
        assert!(out_ok.status.success());
        let stdout = String::from_utf8_lossy(&out_ok.stdout);
        assert!(stdout.contains("\"value\":\"3300\""), "got {stdout}");

        let out_fault = Command::new(&bin_exe).arg("4096").output().unwrap();
        assert!(!out_fault.status.success());
        let stderr = String::from_utf8_lossy(&out_fault.stderr);
        assert!(stderr.contains("\"code\":\"refinement\""), "got {stderr}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emitted_c11_supports_all_l1_constructs_and_i64_min_without_warnings() {
        let src = "module l1c;
type Header = record { magic: u16, len: u8 };
type Window = array<u16, 4>;
type Res = enum { Ok(u16), None };

fn sum_and_check(a: u16, b: u16, c: u16, d: u16, idx: u32) -> u32 {
    let hdr: Header = Header { magic: 42u16, len: 4u8 };
    let w: Window = [a, b, c, d];
    let pick: u16 = w[idx];
    let r: Res = if pick == 0u16 { Res::None } else { Res::Ok(pick + hdr.magic) };
    let extra: u16 = match r { Ok(v) => v, None => 0u16 };
    for i: u32 in 0u32..4u32 acc total: u32 = 0u32 invariant total <= 262140u32 {
        total + widen<u32>(w[i])
    }
    return total + widen<u32>(extra);
}

fn signed_edge(x: i64) -> i64 {
    return x / -1i64;
}";
        let snap = import_source(src, None).unwrap();
        let harness_c = emit_c_harness(&snap, "l1c.sum_and_check").unwrap();
        let dir = std::env::temp_dir().join(format!("verent_c11_l1_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin_c = dir.join("l1.c");
        let bin_exe = dir.join("l1");
        std::fs::write(&bin_c, harness_c).unwrap();
        let status = Command::new("cc")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
            .arg(&bin_c)
            .arg("-o")
            .arg(&bin_exe)
            .status()
            .unwrap();
        assert!(status.success(), "L1 C11 compile failed");

        let ok = Command::new(&bin_exe)
            .args(["10", "20", "30", "40", "2"])
            .output()
            .unwrap();
        assert!(ok.status.success());
        assert!(String::from_utf8_lossy(&ok.stdout).contains("\"172\""));

        let oob = Command::new(&bin_exe)
            .args(["10", "20", "30", "40", "4"])
            .output()
            .unwrap();
        assert!(!oob.status.success());
        assert!(String::from_utf8_lossy(&oob.stderr).contains("out_of_bounds"));

        // Also test signed_edge with i64::MIN (-9223372036854775808) -> overflow
        let signed_c = emit_c_harness(&snap, "l1c.signed_edge").unwrap();
        let s_c = dir.join("signed.c");
        let s_exe = dir.join("signed");
        std::fs::write(&s_c, signed_c).unwrap();
        assert!(Command::new("cc")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
            .arg(&s_c)
            .arg("-o")
            .arg(&s_exe)
            .status()
            .unwrap()
            .success());
        let ovf = Command::new(&s_exe)
            .arg("-9223372036854775808")
            .output()
            .unwrap();
        assert!(!ovf.status.success());
        assert!(String::from_utf8_lossy(&ovf.stderr).contains("overflow"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
