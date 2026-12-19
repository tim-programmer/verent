//! Optional textual LLVM IR backend covering schemas 1-4 scalar and L1 constructs.

use crate::model::*;
use crate::snapshot::Snapshot;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

const FAULT_OVERFLOW: u32 = 1;
const FAULT_DIVISION_BY_ZERO: u32 = 2;
const FAULT_CONVERSION: u32 = 3;
const FAULT_REFINEMENT: u32 = 4;
const FAULT_OUT_OF_BOUNDS: u32 = 5;
const FAULT_INVARIANT: u32 = 6;
const FAULT_LOOP_LIMIT: u32 = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
enum LlvmValType {
    Prim(Primitive),
    Named(String),
    ArrayLit { elem: TypeRef, len: usize },
}

impl LlvmValType {
    fn from_type_ref(ty: &TypeRef) -> Self {
        match ty {
            TypeRef::Primitive(p) => Self::Prim(*p),
            TypeRef::Named(id) => Self::Named(id.clone()),
        }
    }
}

/// Emits standalone textual LLVM IR for all types and functions in `snapshot`.
pub fn emit_llvm(snapshot: &Snapshot) -> Result<String, Diagnostic> {
    let mut emitter = LlvmEmitter::new(snapshot);
    emitter.emit_program(None)
}

/// Emits textual LLVM IR plus a C-runtime `main` CLI harness for `function`.
pub fn emit_llvm_harness(snapshot: &Snapshot, function: &str) -> Result<String, Diagnostic> {
    let fn_id = resolve_function_target(snapshot, function)?;
    let mut emitter = LlvmEmitter::new(snapshot);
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
        "/emit_llvm/function",
        format!("unknown function target {target:?}"),
        Some(target),
    ))
}

fn sanitize_id(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn prim_bits(prim: Primitive) -> u32 {
    match prim {
        Primitive::U8 | Primitive::I8 => 8,
        Primitive::U16 | Primitive::I16 => 16,
        Primitive::U32 | Primitive::I32 => 32,
        Primitive::U64 | Primitive::I64 => 64,
        Primitive::Bool => 1,
        Primitive::Unit => 8,
    }
}

fn is_signed_prim(prim: Primitive) -> bool {
    matches!(
        prim,
        Primitive::I8 | Primitive::I16 | Primitive::I32 | Primitive::I64
    )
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

fn llvm_prim(prim: Primitive) -> &'static str {
    match prim {
        Primitive::U8 | Primitive::I8 | Primitive::Unit => "i8",
        Primitive::U16 | Primitive::I16 => "i16",
        Primitive::U32 | Primitive::I32 => "i32",
        Primitive::U64 | Primitive::I64 => "i64",
        Primitive::Bool => "i1",
    }
}

fn type_ref_key(ty: &TypeRef) -> String {
    match ty {
        TypeRef::Primitive(p) => format!("p_{}", prim_suffix(*p)),
        TypeRef::Named(id) => format!("n_{}", sanitize_id(id)),
    }
}

fn encode_llvm_c_string(text: &str) -> (String, usize) {
    let bytes = text.as_bytes();
    let mut escaped = String::with_capacity(bytes.len() + 8);
    for &b in bytes {
        match b {
            b'"' | b'\\' => {
                let _ = write!(escaped, "\\{b:02X}");
            }
            0x20..=0x7E => escaped.push(b as char),
            _ => {
                let _ = write!(escaped, "\\{b:02X}");
            }
        }
    }
    escaped.push_str("\\00");
    (escaped, bytes.len() + 1)
}

struct FnBuilder {
    reg_counter: usize,
    lbl_counter: usize,
    allocas: String,
    body: String,
    terminated: bool,
}

impl FnBuilder {
    fn new() -> Self {
        Self {
            reg_counter: 0,
            lbl_counter: 0,
            allocas: String::new(),
            body: String::new(),
            terminated: false,
        }
    }

    fn next_reg(&mut self, prefix: &str) -> String {
        self.reg_counter += 1;
        format!("%{prefix}_{}", self.reg_counter)
    }

    fn next_lbl(&mut self, prefix: &str) -> String {
        self.lbl_counter += 1;
        format!("{prefix}_{}", self.lbl_counter)
    }

    fn alloca(&mut self, ty: &str, prefix: &str) -> String {
        let reg = self.next_reg(prefix);
        let _ = writeln!(self.allocas, "  {reg} = alloca {ty}");
        reg
    }

    fn emit(&mut self, inst: &str) {
        let _ = writeln!(self.body, "  {inst}");
    }

    fn term(&mut self, inst: &str) {
        let _ = writeln!(self.body, "  {inst}");
        self.terminated = true;
    }

    fn label(&mut self, lbl: &str) {
        let _ = writeln!(self.body, "{lbl}:");
        self.terminated = false;
    }

    fn emit_fault_if_true(&mut self, cond: &str, fault_code: u32, ret_ty: &str, tag: &str) {
        let flbl = self.next_lbl(&format!("{tag}_fault"));
        let olbl = self.next_lbl(&format!("{tag}_ok"));
        self.term(&format!("br i1 {cond}, label %{flbl}, label %{olbl}"));
        self.label(&flbl);
        self.emit(&format!("store i32 {fault_code}, ptr %fault_slot"));
        self.term(&format!("ret {ret_ty} zeroinitializer"));
        self.label(&olbl);
    }

    fn emit_propagate_if_false(&mut self, ok_cond: &str, ret_ty: &str, tag: &str) {
        let olbl = self.next_lbl(&format!("{tag}_ok"));
        let flbl = self.next_lbl(&format!("{tag}_fault"));
        self.term(&format!("br i1 {ok_cond}, label %{olbl}, label %{flbl}"));
        self.label(&flbl);
        self.term(&format!("ret {ret_ty} zeroinitializer"));
        self.label(&olbl);
    }

    fn emit_propagate_fault_slot(&mut self, ret_ty: &str, tag: &str) {
        let fc = self.next_reg("fc");
        let has_fault = self.next_reg("has_fault");
        self.emit(&format!("{fc} = load i32, ptr %fault_slot"));
        self.emit(&format!("{has_fault} = icmp ne i32 {fc}, 0"));
        let flbl = self.next_lbl(&format!("{tag}_fault"));
        let olbl = self.next_lbl(&format!("{tag}_ok"));
        self.term(&format!("br i1 {has_fault}, label %{flbl}, label %{olbl}"));
        self.label(&flbl);
        self.term(&format!("ret {ret_ty} zeroinitializer"));
        self.label(&olbl);
    }

    fn finish(self, signature: &str) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "{signature} {{");
        s.push_str("entry:\n");
        s.push_str(&self.allocas);
        s.push_str(&self.body);
        s.push_str("}\n\n");
        s
    }
}

struct EnumLayout {
    variants: BTreeMap<String, (u32, Option<usize>)>,
}

struct LlvmEmitter<'a> {
    snapshot: &'a Snapshot,
    types_by_id: BTreeMap<&'a str, &'a TypeDef>,
    funcs_by_id: BTreeMap<&'a str, &'a Function>,
    enum_layouts: BTreeMap<&'a str, EnumLayout>,
    array_lit_eqs: BTreeMap<(String, usize), (TypeRef, String)>,
    used_overflow_intrinsics: BTreeSet<(String, u32)>,
    string_pool: BTreeMap<String, (String, String, usize)>,
    string_seq: usize,
    type_defs_ir: String,
    functions_ir: String,
}

impl<'a> LlvmEmitter<'a> {
    fn new(snapshot: &'a Snapshot) -> Self {
        let program = snapshot.program();
        let types_by_id: BTreeMap<&'a str, &'a TypeDef> =
            program.types.iter().map(|t| (t.id.as_str(), t)).collect();
        let funcs_by_id: BTreeMap<&'a str, &'a Function> = program
            .functions
            .iter()
            .map(|f| (f.id.as_str(), f))
            .collect();
        let mut enum_layouts = BTreeMap::new();
        for td in &program.types {
            if let Some(L1Type::Enum { variants }) = &td.l1 {
                let mut map = BTreeMap::new();
                let mut slot = 1usize;
                for (tag_idx, v) in variants.iter().enumerate() {
                    let payload_slot = v.payload.as_ref().map(|_| {
                        let idx = slot;
                        slot += 1;
                        idx
                    });
                    map.insert(v.name.clone(), (tag_idx as u32, payload_slot));
                }
                enum_layouts.insert(td.id.as_str(), EnumLayout { variants: map });
            }
        }
        Self {
            snapshot,
            types_by_id,
            funcs_by_id,
            enum_layouts,
            array_lit_eqs: BTreeMap::new(),
            used_overflow_intrinsics: BTreeSet::new(),
            string_pool: BTreeMap::new(),
            string_seq: 0,
            type_defs_ir: String::new(),
            functions_ir: String::new(),
        }
    }

    fn intern_str(&mut self, text: &str) -> String {
        if let Some((sym, _, _)) = self.string_pool.get(text) {
            return sym.clone();
        }
        self.string_seq += 1;
        let sym = format!("@.str.{}", self.string_seq);
        let (escaped, len) = encode_llvm_c_string(text);
        self.string_pool
            .insert(text.to_owned(), (sym.clone(), escaped, len));
        sym
    }

    fn str_gep(&mut self, text: &str) -> String {
        let sym = self.intern_str(text);
        let (_, _, len) = self.string_pool[text];
        format!("getelementptr inbounds ([{len} x i8], ptr {sym}, i32 0, i32 0)")
    }

    fn emit_program(&mut self, harness_fn_id: Option<&str>) -> Result<String, Diagnostic> {
        if let Some(fn_id) = harness_fn_id {
            let func = self.funcs_by_id[fn_id];
            for p in &func.params {
                if let TypeRef::Named(tid) = &p.ty {
                    if self.types_by_id[tid.as_str()].l1.is_some() {
                        return Err(Diagnostic::new(
                            "unsupported",
                            "/emit_llvm/harness",
                            format!(
                                "LLVM harness CLI driver supports scalar parameters only (parameter {} is L1 composite)",
                                p.name
                            ),
                            Some(fn_id),
                        ));
                    }
                }
            }
        }

        self.emit_type_defs()?;
        self.emit_functions()?;
        self.emit_array_lit_eq_helpers();
        if let Some(fn_id) = harness_fn_id {
            self.emit_harness_main(fn_id);
        }

        let mut out = String::new();
        self.write_header(&mut out);
        out.push_str(&self.type_defs_ir);
        out.push('\n');
        for (sym, escaped, len) in self.string_pool.values() {
            let _ = writeln!(
                out,
                "{sym} = private unnamed_addr constant [{len} x i8] c\"{escaped}\", align 1"
            );
        }
        if !self.string_pool.is_empty() {
            out.push('\n');
        }
        for (op_name, bits) in &self.used_overflow_intrinsics {
            let _ = writeln!(
                out,
                "declare {{ i{bits}, i1 }} @llvm.{op_name}.with.overflow.i{bits}(i{bits}, i{bits})"
            );
        }
        if !self.used_overflow_intrinsics.is_empty() {
            out.push('\n');
        }
        if harness_fn_id.is_some() {
            out.push_str(
                "@stderr = external global ptr\n\
                 declare i32 @printf(ptr, ...)\n\
                 declare i32 @fprintf(ptr, ptr, ...)\n\
                 declare i32 @strcmp(ptr, ptr)\n\n",
            );
        }
        out.push_str(&self.functions_ir);
        Ok(out)
    }

    fn write_header(&self, out: &mut String) {
        let _ = writeln!(
            out,
            "; Generated by Verent LLVM IR backend (snapshot {}).",
            self.snapshot.hash()
        );
        out.push_str(
            "; UNVERIFIED TARGET CONSTRAINTS (UNKNOWN):\n\
             ;   - target_abi: host C/LLVM target ABI, pointer width, and aggregate layout/padding\n\
             ;   - endianness: host endianness assumed; no wire-byte serialization performed\n\
             ;   - mmio_memory_ordering: volatile MMIO ordering and memory barriers are unverified\n\
             ;   - dma_aliasing: DMA coherency and bus-master aliasing are unverified\n\
             ;   - wcet: worst-case execution time is unverified on target silicon\n\
             ;   - stack_budget: stack frame depth and aggregate alloca/value-copy size are unverified\n\
             ;   - interrupt_latency: interrupt masking and ISR latency bounds are unverified\n\n",
        );
    }

    fn emit_type_defs(&mut self) -> Result<(), Diagnostic> {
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
            let san_tid = sanitize_id(&td.id);
            match &td.l1 {
                None => {
                    let _ = writeln!(
                        self.type_defs_ir,
                        "%verent.t.{san_tid} = type {}",
                        llvm_prim(td.repr)
                    );
                }
                Some(L1Type::Record { fields }) => {
                    let field_tys: Vec<String> =
                        fields.iter().map(|f| self.llvm_type_ref(&f.ty)).collect();
                    let _ = writeln!(
                        self.type_defs_ir,
                        "%verent.t.{san_tid} = type {{ {} }}",
                        field_tys.join(", ")
                    );
                }
                Some(L1Type::Array { elem, len }) => {
                    let _ = writeln!(
                        self.type_defs_ir,
                        "%verent.t.{san_tid} = type [{len} x {}]",
                        self.llvm_type_ref(elem)
                    );
                }
                Some(L1Type::Enum { variants }) => {
                    let mut slots = vec!["i32".to_owned()];
                    for v in variants {
                        if let Some(payload) = &v.payload {
                            slots.push(self.llvm_type_ref(payload));
                        }
                    }
                    let _ = writeln!(
                        self.type_defs_ir,
                        "%verent.t.{san_tid} = type {{ {} }}",
                        slots.join(", ")
                    );
                }
            }
        }

        for id in ordered {
            let td = self.types_by_id[id];
            self.emit_type_helpers(td);
        }
        Ok(())
    }

    fn emit_type_helpers(&mut self, td: &TypeDef) {
        let san_tid = sanitize_id(&td.id);
        let ty_name = format!("%verent.t.{san_tid}");

        // Equality helper: define i1 @verent_eq_<tid>(<ty> %a, <ty> %b)
        let mut eq_fn = FnBuilder::new();
        match &td.l1 {
            None => {
                if td.repr == Primitive::Unit {
                    eq_fn.term("ret i1 1");
                } else {
                    let cmp = eq_fn.next_reg("eq");
                    eq_fn.emit(&format!("{cmp} = icmp eq {ty_name} %a, %b"));
                    eq_fn.term(&format!("ret i1 {cmp}"));
                }
            }
            Some(L1Type::Record { fields }) => {
                for (i, f) in fields.iter().enumerate() {
                    let fa = eq_fn.next_reg("fa");
                    let fb = eq_fn.next_reg("fb");
                    eq_fn.emit(&format!("{fa} = extractvalue {ty_name} %a, {i}"));
                    eq_fn.emit(&format!("{fb} = extractvalue {ty_name} %b, {i}"));
                    let f_eq = self.emit_eq_values(
                        &mut eq_fn,
                        &LlvmValType::from_type_ref(&f.ty),
                        &fa,
                        &fb,
                    );
                    let neq_lbl = eq_fn.next_lbl("rec_neq");
                    let next_lbl = eq_fn.next_lbl("rec_next");
                    eq_fn.term(&format!(
                        "br i1 {f_eq}, label %{next_lbl}, label %{neq_lbl}"
                    ));
                    eq_fn.label(&neq_lbl);
                    eq_fn.term("ret i1 0");
                    eq_fn.label(&next_lbl);
                }
                eq_fn.term("ret i1 1");
            }
            Some(L1Type::Array { elem, len }) => {
                let pa = eq_fn.alloca(&ty_name, "pa");
                let pb = eq_fn.alloca(&ty_name, "pb");
                let idx_slot = eq_fn.alloca("i64", "idx");
                eq_fn.emit(&format!("store {ty_name} %a, ptr {pa}"));
                eq_fn.emit(&format!("store {ty_name} %b, ptr {pb}"));
                eq_fn.emit(&format!("store i64 0, ptr {idx_slot}"));
                let loop_hdr = eq_fn.next_lbl("arr_eq_hdr");
                let loop_body = eq_fn.next_lbl("arr_eq_body");
                let loop_done = eq_fn.next_lbl("arr_eq_done");
                let neq_lbl = eq_fn.next_lbl("arr_neq");
                let next_lbl = eq_fn.next_lbl("arr_next");
                eq_fn.term(&format!("br label %{loop_hdr}"));

                eq_fn.label(&loop_hdr);
                let cur = eq_fn.next_reg("i");
                let cond = eq_fn.next_reg("lt");
                eq_fn.emit(&format!("{cur} = load i64, ptr {idx_slot}"));
                eq_fn.emit(&format!("{cond} = icmp ult i64 {cur}, {len}"));
                eq_fn.term(&format!(
                    "br i1 {cond}, label %{loop_body}, label %{loop_done}"
                ));

                eq_fn.label(&loop_body);
                let elem_ty = self.llvm_type_ref(elem);
                let epa = eq_fn.next_reg("epa");
                let epb = eq_fn.next_reg("epb");
                let ea = eq_fn.next_reg("ea");
                let eb = eq_fn.next_reg("eb");
                eq_fn.emit(&format!(
                    "{epa} = getelementptr inbounds {ty_name}, ptr {pa}, i32 0, i64 {cur}"
                ));
                eq_fn.emit(&format!(
                    "{epb} = getelementptr inbounds {ty_name}, ptr {pb}, i32 0, i64 {cur}"
                ));
                eq_fn.emit(&format!("{ea} = load {elem_ty}, ptr {epa}"));
                eq_fn.emit(&format!("{eb} = load {elem_ty}, ptr {epb}"));
                let e_eq =
                    self.emit_eq_values(&mut eq_fn, &LlvmValType::from_type_ref(elem), &ea, &eb);
                eq_fn.term(&format!(
                    "br i1 {e_eq}, label %{next_lbl}, label %{neq_lbl}"
                ));

                eq_fn.label(&neq_lbl);
                eq_fn.term("ret i1 0");

                eq_fn.label(&next_lbl);
                let nxt = eq_fn.next_reg("inxt");
                eq_fn.emit(&format!("{nxt} = add i64 {cur}, 1"));
                eq_fn.emit(&format!("store i64 {nxt}, ptr {idx_slot}"));
                eq_fn.term(&format!("br label %{loop_hdr}"));

                eq_fn.label(&loop_done);
                eq_fn.term("ret i1 1");
            }
            Some(L1Type::Enum { variants }) => {
                let ta = eq_fn.next_reg("ta");
                let tb = eq_fn.next_reg("tb");
                let tag_eq = eq_fn.next_reg("teq");
                eq_fn.emit(&format!("{ta} = extractvalue {ty_name} %a, 0"));
                eq_fn.emit(&format!("{tb} = extractvalue {ty_name} %b, 0"));
                eq_fn.emit(&format!("{tag_eq} = icmp eq i32 {ta}, {tb}"));
                let same_tag_lbl = eq_fn.next_lbl("enum_same_tag");
                let neq_lbl = eq_fn.next_lbl("enum_neq");
                eq_fn.term(&format!(
                    "br i1 {tag_eq}, label %{same_tag_lbl}, label %{neq_lbl}"
                ));
                eq_fn.label(&neq_lbl);
                eq_fn.term("ret i1 0");

                eq_fn.label(&same_tag_lbl);
                let def_lbl = eq_fn.next_lbl("enum_def");
                let mut cases = Vec::with_capacity(variants.len());
                let mut arm_lbls = Vec::with_capacity(variants.len());
                for (tag_idx, _) in variants.iter().enumerate() {
                    let lbl = eq_fn.next_lbl(&format!("enum_arm_{tag_idx}"));
                    cases.push(format!("i32 {tag_idx}, label %{lbl}"));
                    arm_lbls.push(lbl);
                }
                eq_fn.term(&format!(
                    "switch i32 {ta}, label %{def_lbl} [ {} ]",
                    cases.join(" ")
                ));
                for (v, lbl) in variants.iter().zip(arm_lbls) {
                    eq_fn.label(&lbl);
                    if let Some(payload) = &v.payload {
                        let (_, Some(slot_idx)) =
                            self.enum_layouts[td.id.as_str()].variants[&v.name]
                        else {
                            unreachable!("payload slot expected")
                        };
                        let pa = eq_fn.next_reg("pa");
                        let pb = eq_fn.next_reg("pb");
                        eq_fn.emit(&format!("{pa} = extractvalue {ty_name} %a, {slot_idx}"));
                        eq_fn.emit(&format!("{pb} = extractvalue {ty_name} %b, {slot_idx}"));
                        let p_eq = self.emit_eq_values(
                            &mut eq_fn,
                            &LlvmValType::from_type_ref(payload),
                            &pa,
                            &pb,
                        );
                        eq_fn.term(&format!("ret i1 {p_eq}"));
                    } else {
                        eq_fn.term("ret i1 1");
                    }
                }
                eq_fn.label(&def_lbl);
                eq_fn.term("ret i1 0");
            }
        }
        self.functions_ir.push_str(&eq_fn.finish(&format!(
            "define internal i1 @verent_eq_{san_tid}({ty_name} %a, {ty_name} %b)"
        )));

        // Refinement check helper: define i1 @verent_check_<tid>(ptr noalias %fault_slot, <ty> %val)
        let mut chk_fn = FnBuilder::new();
        match &td.l1 {
            None => {
                if let Some(bounds) = &td.bounds {
                    let (pmin, pmax) = td.repr.integer_bounds().expect("integer bounds");
                    let min = bounds.min.parse::<i128>().expect("valid min");
                    let max = bounds.max.parse::<i128>().expect("valid max");
                    let signed = is_signed_prim(td.repr);
                    let lt_op = if signed { "slt" } else { "ult" };
                    let gt_op = if signed { "sgt" } else { "ugt" };
                    if min > pmin {
                        let c_low = chk_fn.next_reg("low");
                        chk_fn.emit(&format!("{c_low} = icmp {lt_op} {ty_name} %val, {min}"));
                        chk_fn.emit_fault_if_true(&c_low, FAULT_REFINEMENT, "i1", "min");
                    }
                    if max < pmax {
                        let c_high = chk_fn.next_reg("high");
                        chk_fn.emit(&format!("{c_high} = icmp {gt_op} {ty_name} %val, {max}"));
                        chk_fn.emit_fault_if_true(&c_high, FAULT_REFINEMENT, "i1", "max");
                    }
                }
                chk_fn.term("ret i1 1");
            }
            Some(L1Type::Record { fields }) => {
                for (i, f) in fields.iter().enumerate() {
                    if let TypeRef::Named(sub) = &f.ty {
                        let fv = chk_fn.next_reg("fv");
                        let ok = chk_fn.next_reg("fok");
                        let sub_ty = self.llvm_type_ref(&f.ty);
                        let sub_san = sanitize_id(sub);
                        chk_fn.emit(&format!("{fv} = extractvalue {ty_name} %val, {i}"));
                        chk_fn.emit(&format!(
                            "{ok} = call i1 @verent_check_{sub_san}(ptr %fault_slot, {sub_ty} {fv})"
                        ));
                        chk_fn.emit_propagate_if_false(&ok, "i1", "rec_chk");
                    }
                }
                chk_fn.term("ret i1 1");
            }
            Some(L1Type::Array { elem, len }) => {
                if let TypeRef::Named(sub) = elem {
                    let sub_san = sanitize_id(sub);
                    let elem_ty = self.llvm_type_ref(elem);
                    let arr_slot = chk_fn.alloca(&ty_name, "arr");
                    let idx_slot = chk_fn.alloca("i64", "idx");
                    chk_fn.emit(&format!("store {ty_name} %val, ptr {arr_slot}"));
                    chk_fn.emit(&format!("store i64 0, ptr {idx_slot}"));
                    let hdr = chk_fn.next_lbl("arr_chk_hdr");
                    let body = chk_fn.next_lbl("arr_chk_body");
                    let done = chk_fn.next_lbl("arr_chk_done");
                    chk_fn.term(&format!("br label %{hdr}"));

                    chk_fn.label(&hdr);
                    let cur = chk_fn.next_reg("i");
                    let cond = chk_fn.next_reg("lt");
                    chk_fn.emit(&format!("{cur} = load i64, ptr {idx_slot}"));
                    chk_fn.emit(&format!("{cond} = icmp ult i64 {cur}, {len}"));
                    chk_fn.term(&format!("br i1 {cond}, label %{body}, label %{done}"));

                    chk_fn.label(&body);
                    let ep = chk_fn.next_reg("ep");
                    let ev = chk_fn.next_reg("ev");
                    let ok = chk_fn.next_reg("ok");
                    chk_fn.emit(&format!(
                        "{ep} = getelementptr inbounds {ty_name}, ptr {arr_slot}, i32 0, i64 {cur}"
                    ));
                    chk_fn.emit(&format!("{ev} = load {elem_ty}, ptr {ep}"));
                    chk_fn.emit(&format!(
                        "{ok} = call i1 @verent_check_{sub_san}(ptr %fault_slot, {elem_ty} {ev})"
                    ));
                    chk_fn.emit_propagate_if_false(&ok, "i1", "arr_elem_chk");
                    let nxt = chk_fn.next_reg("inxt");
                    chk_fn.emit(&format!("{nxt} = add i64 {cur}, 1"));
                    chk_fn.emit(&format!("store i64 {nxt}, ptr {idx_slot}"));
                    chk_fn.term(&format!("br label %{hdr}"));

                    chk_fn.label(&done);
                }
                chk_fn.term("ret i1 1");
            }
            Some(L1Type::Enum { variants }) => {
                if variants
                    .iter()
                    .any(|v| matches!(v.payload, Some(TypeRef::Named(_))))
                {
                    let tag = chk_fn.next_reg("tag");
                    chk_fn.emit(&format!("{tag} = extractvalue {ty_name} %val, 0"));
                    let ok_lbl = chk_fn.next_lbl("enum_chk_ok");
                    let mut cases = Vec::new();
                    let mut payload_arms = Vec::new();
                    let layout = &self.enum_layouts[td.id.as_str()];
                    for v in variants {
                        if let Some(TypeRef::Named(sub)) = &v.payload {
                            let (tag_idx, Some(slot_idx)) = layout.variants[&v.name] else {
                                unreachable!("payload slot")
                            };
                            let lbl = chk_fn.next_lbl(&format!("enum_chk_{tag_idx}"));
                            cases.push(format!("i32 {tag_idx}, label %{lbl}"));
                            payload_arms.push((lbl, sub.clone(), slot_idx));
                        }
                    }
                    chk_fn.term(&format!(
                        "switch i32 {tag}, label %{ok_lbl} [ {} ]",
                        cases.join(" ")
                    ));
                    for (lbl, sub, slot_idx) in payload_arms {
                        chk_fn.label(&lbl);
                        let sub_ty = self.llvm_type_ref(&TypeRef::Named(sub.clone()));
                        let sub_san = sanitize_id(&sub);
                        let pv = chk_fn.next_reg("pv");
                        let ok = chk_fn.next_reg("pok");
                        chk_fn.emit(&format!("{pv} = extractvalue {ty_name} %val, {slot_idx}"));
                        chk_fn.emit(&format!(
                            "{ok} = call i1 @verent_check_{sub_san}(ptr %fault_slot, {sub_ty} {pv})"
                        ));
                        chk_fn.term(&format!("ret i1 {ok}"));
                    }
                    chk_fn.label(&ok_lbl);
                }
                chk_fn.term("ret i1 1");
            }
        }
        self.functions_ir.push_str(&chk_fn.finish(&format!(
            "define internal i1 @verent_check_{san_tid}(ptr noalias %fault_slot, {ty_name} %val)"
        )));
    }

    fn emit_array_lit_eq_helpers(&mut self) {
        let entries: Vec<(TypeRef, usize, String)> = self
            .array_lit_eqs
            .iter()
            .map(|((_, len), (elem, name))| (elem.clone(), *len, name.clone()))
            .collect();
        for (elem, len, fn_name) in entries {
            let elem_ty = self.llvm_type_ref(&elem);
            let arr_ty = format!("[{len} x {elem_ty}]");
            let mut eq_fn = FnBuilder::new();
            let pa = eq_fn.alloca(&arr_ty, "pa");
            let pb = eq_fn.alloca(&arr_ty, "pb");
            let idx_slot = eq_fn.alloca("i64", "idx");
            eq_fn.emit(&format!("store {arr_ty} %a, ptr {pa}"));
            eq_fn.emit(&format!("store {arr_ty} %b, ptr {pb}"));
            eq_fn.emit(&format!("store i64 0, ptr {idx_slot}"));
            let hdr = eq_fn.next_lbl("aleq_hdr");
            let body = eq_fn.next_lbl("aleq_body");
            let done = eq_fn.next_lbl("aleq_done");
            let neq_lbl = eq_fn.next_lbl("aleq_neq");
            let next_lbl = eq_fn.next_lbl("aleq_next");
            eq_fn.term(&format!("br label %{hdr}"));

            eq_fn.label(&hdr);
            let cur = eq_fn.next_reg("i");
            let cond = eq_fn.next_reg("lt");
            eq_fn.emit(&format!("{cur} = load i64, ptr {idx_slot}"));
            eq_fn.emit(&format!("{cond} = icmp ult i64 {cur}, {len}"));
            eq_fn.term(&format!("br i1 {cond}, label %{body}, label %{done}"));

            eq_fn.label(&body);
            let epa = eq_fn.next_reg("epa");
            let epb = eq_fn.next_reg("epb");
            let ea = eq_fn.next_reg("ea");
            let eb = eq_fn.next_reg("eb");
            eq_fn.emit(&format!(
                "{epa} = getelementptr inbounds {arr_ty}, ptr {pa}, i32 0, i64 {cur}"
            ));
            eq_fn.emit(&format!(
                "{epb} = getelementptr inbounds {arr_ty}, ptr {pb}, i32 0, i64 {cur}"
            ));
            eq_fn.emit(&format!("{ea} = load {elem_ty}, ptr {epa}"));
            eq_fn.emit(&format!("{eb} = load {elem_ty}, ptr {epb}"));
            let e_eq =
                self.emit_eq_values(&mut eq_fn, &LlvmValType::from_type_ref(&elem), &ea, &eb);
            eq_fn.term(&format!(
                "br i1 {e_eq}, label %{next_lbl}, label %{neq_lbl}"
            ));

            eq_fn.label(&neq_lbl);
            eq_fn.term("ret i1 0");

            eq_fn.label(&next_lbl);
            let nxt = eq_fn.next_reg("inxt");
            eq_fn.emit(&format!("{nxt} = add i64 {cur}, 1"));
            eq_fn.emit(&format!("store i64 {nxt}, ptr {idx_slot}"));
            eq_fn.term(&format!("br label %{hdr}"));

            eq_fn.label(&done);
            eq_fn.term("ret i1 1");

            self.functions_ir.push_str(&eq_fn.finish(&format!(
                "define internal i1 @{fn_name}({arr_ty} %a, {arr_ty} %b)"
            )));
        }
    }

    fn emit_eq_values(
        &mut self,
        b: &mut FnBuilder,
        ty: &LlvmValType,
        a: &str,
        rhs: &str,
    ) -> String {
        match ty {
            LlvmValType::Prim(Primitive::Unit) => "1".into(),
            LlvmValType::Prim(p) => {
                let lty = llvm_prim(*p);
                let res = b.next_reg("eq");
                b.emit(&format!("{res} = icmp eq {lty} {a}, {rhs}"));
                res
            }
            LlvmValType::Named(tid) => {
                let lty = format!("%verent.t.{}", sanitize_id(tid));
                let san_tid = sanitize_id(tid);
                let res = b.next_reg("eq");
                b.emit(&format!(
                    "{res} = call i1 @verent_eq_{san_tid}({lty} {a}, {lty} {rhs})"
                ));
                res
            }
            LlvmValType::ArrayLit { elem, len } => {
                let key = (type_ref_key(elem), *len);
                let helper = if let Some((_, name)) = self.array_lit_eqs.get(&key) {
                    name.clone()
                } else {
                    let name = format!("verent_eq_arr_{}_{len}", key.0);
                    self.array_lit_eqs.insert(key, (elem.clone(), name.clone()));
                    name
                };
                let elem_ty = self.llvm_type_ref(elem);
                let arr_ty = format!("[{len} x {elem_ty}]");
                let res = b.next_reg("aeq");
                b.emit(&format!(
                    "{res} = call i1 @{helper}({arr_ty} {a}, {arr_ty} {rhs})"
                ));
                res
            }
        }
    }

    fn emit_functions(&mut self) -> Result<(), Diagnostic> {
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
        let ret_ty = self.llvm_type_ref(&func.result);
        let san_fn = sanitize_id(&func.id);
        let mut sig = format!("define {ret_ty} @verent_fn_{san_fn}(ptr noalias %fault_slot");
        for (i, p) in func.params.iter().enumerate() {
            let p_ty = self.llvm_type_ref(&p.ty);
            let _ = write!(sig, ", {p_ty} %arg_{i}");
        }
        sig.push(')');

        let mut b = FnBuilder::new();
        let mut locals: BTreeMap<String, (String, LlvmValType)> = BTreeMap::new();

        for (i, p) in func.params.iter().enumerate() {
            let p_ty = self.llvm_type_ref(&p.ty);
            let slot = b.alloca(&p_ty, &format!("p_{}", sanitize_id(&p.id)));
            b.emit(&format!("store {p_ty} %arg_{i}, ptr {slot}"));
            if let TypeRef::Named(tid) = &p.ty {
                let san_tid = sanitize_id(tid);
                let ok = b.next_reg("pok");
                b.emit(&format!(
                    "{ok} = call i1 @verent_check_{san_tid}(ptr %fault_slot, {p_ty} %arg_{i})"
                ));
                b.emit_propagate_if_false(&ok, &ret_ty, "param_chk");
            }
            locals.insert(p.id.clone(), (slot, LlvmValType::from_type_ref(&p.ty)));
        }

        for stmt in &func.body {
            match stmt {
                Stmt::Let { binding, value } => {
                    let (rhs_val, _) =
                        self.emit_expr(&mut b, value, &locals, Some(&binding.ty), &ret_ty)?;
                    let b_ty = self.llvm_type_ref(&binding.ty);
                    let slot = b.alloca(&b_ty, &format!("let_{}", sanitize_id(&binding.id)));
                    b.emit(&format!("store {b_ty} {rhs_val}, ptr {slot}"));
                    if let TypeRef::Named(tid) = &binding.ty {
                        let san_tid = sanitize_id(tid);
                        let ok = b.next_reg("lok");
                        b.emit(&format!(
                            "{ok} = call i1 @verent_check_{san_tid}(ptr %fault_slot, {b_ty} {rhs_val})"
                        ));
                        b.emit_propagate_if_false(&ok, &ret_ty, "let_chk");
                    }
                    locals.insert(
                        binding.id.clone(),
                        (slot, LlvmValType::from_type_ref(&binding.ty)),
                    );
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
                    let idx_ty = self.llvm_type_ref(&index.ty);
                    let (start_val, _) =
                        self.emit_expr(&mut b, start, &locals, Some(&index.ty), &ret_ty)?;
                    if let TypeRef::Named(tid) = &index.ty {
                        let san_tid = sanitize_id(tid);
                        let ok = b.next_reg("sok");
                        b.emit(&format!(
                            "{ok} = call i1 @verent_check_{san_tid}(ptr %fault_slot, {idx_ty} {start_val})"
                        ));
                        b.emit_propagate_if_false(&ok, &ret_ty, "fstart_chk");
                    }
                    let (end_val, _) =
                        self.emit_expr(&mut b, end, &locals, Some(&index.ty), &ret_ty)?;
                    if let TypeRef::Named(tid) = &index.ty {
                        let san_tid = sanitize_id(tid);
                        let ok = b.next_reg("eok");
                        b.emit(&format!(
                            "{ok} = call i1 @verent_check_{san_tid}(ptr %fault_slot, {idx_ty} {end_val})"
                        ));
                        b.emit_propagate_if_false(&ok, &ret_ty, "fend_chk");
                    }

                    // Check start <= end and end - start <= MAX_LOOP_ITERS without overflow.
                    let gt_op = if is_signed_prim(idx_prim) {
                        "sgt"
                    } else {
                        "ugt"
                    };
                    let bad_order = b.next_reg("bad_order");
                    b.emit(&format!(
                        "{bad_order} = icmp {gt_op} {idx_ty} {start_val}, {end_val}"
                    ));
                    b.emit_fault_if_true(&bad_order, FAULT_LOOP_LIMIT, &ret_ty, "loop_ord");
                    if prim_bits(idx_prim) >= 16 {
                        let span = b.next_reg("span");
                        let too_long = b.next_reg("too_long");
                        b.emit(&format!("{span} = sub {idx_ty} {end_val}, {start_val}"));
                        b.emit(&format!(
                            "{too_long} = icmp ugt {idx_ty} {span}, {MAX_LOOP_ITERS}"
                        ));
                        b.emit_fault_if_true(&too_long, FAULT_LOOP_LIMIT, &ret_ty, "loop_span");
                    }

                    let (init_val, _) =
                        self.emit_expr(&mut b, init, &locals, Some(&acc.ty), &ret_ty)?;
                    let acc_ty = self.llvm_type_ref(&acc.ty);
                    let idx_slot = b.alloca(&idx_ty, &format!("idx_{}", sanitize_id(&index.id)));
                    let acc_slot = b.alloca(&acc_ty, &format!("acc_{}", sanitize_id(&acc.id)));
                    b.emit(&format!("store {idx_ty} {start_val}, ptr {idx_slot}"));
                    b.emit(&format!("store {acc_ty} {init_val}, ptr {acc_slot}"));
                    if let TypeRef::Named(tid) = &acc.ty {
                        let san_tid = sanitize_id(tid);
                        let ok = b.next_reg("iok");
                        b.emit(&format!(
                            "{ok} = call i1 @verent_check_{san_tid}(ptr %fault_slot, {acc_ty} {init_val})"
                        ));
                        b.emit_propagate_if_false(&ok, &ret_ty, "finit_chk");
                    }

                    let mut loop_locals = locals.clone();
                    loop_locals.insert(
                        index.id.clone(),
                        (idx_slot.clone(), LlvmValType::Prim(idx_prim)),
                    );
                    loop_locals.insert(
                        acc.id.clone(),
                        (acc_slot.clone(), LlvmValType::from_type_ref(&acc.ty)),
                    );

                    let hdr = b.next_lbl("for_hdr");
                    let step_lbl = b.next_lbl("for_step");
                    let exit_lbl = b.next_lbl("for_exit");
                    b.term(&format!("br label %{hdr}"));

                    b.label(&hdr);
                    if let Some(inv) = invariant {
                        let (inv_val, _) = self.emit_pred(&mut b, inv, &loop_locals, &ret_ty)?;
                        let inv_bad = b.next_reg("inv_bad");
                        b.emit(&format!("{inv_bad} = xor i1 {inv_val}, 1"));
                        b.emit_fault_if_true(&inv_bad, FAULT_INVARIANT, &ret_ty, "inv");
                    }
                    let cur_idx = b.next_reg("cur_idx");
                    let at_end = b.next_reg("at_end");
                    b.emit(&format!("{cur_idx} = load {idx_ty}, ptr {idx_slot}"));
                    b.emit(&format!("{at_end} = icmp eq {idx_ty} {cur_idx}, {end_val}"));
                    b.term(&format!(
                        "br i1 {at_end}, label %{exit_lbl}, label %{step_lbl}"
                    ));

                    b.label(&step_lbl);
                    let (step_val, _) =
                        self.emit_expr(&mut b, step, &loop_locals, Some(&acc.ty), &ret_ty)?;
                    if let TypeRef::Named(tid) = &acc.ty {
                        let san_tid = sanitize_id(tid);
                        let ok = b.next_reg("stok");
                        b.emit(&format!(
                            "{ok} = call i1 @verent_check_{san_tid}(ptr %fault_slot, {acc_ty} {step_val})"
                        ));
                        b.emit_propagate_if_false(&ok, &ret_ty, "fstep_chk");
                    }
                    b.emit(&format!("store {acc_ty} {step_val}, ptr {acc_slot}"));
                    let next_idx = b.next_reg("next_idx");
                    b.emit(&format!("{next_idx} = add {idx_ty} {cur_idx}, 1"));
                    b.emit(&format!("store {idx_ty} {next_idx}, ptr {idx_slot}"));
                    b.term(&format!("br label %{hdr}"));

                    b.label(&exit_lbl);
                    locals.insert(
                        acc.id.clone(),
                        (acc_slot, LlvmValType::from_type_ref(&acc.ty)),
                    );
                }
                Stmt::Return(expr) => {
                    let (ret_val, _) =
                        self.emit_expr(&mut b, expr, &locals, Some(&func.result), &ret_ty)?;
                    if let TypeRef::Named(tid) = &func.result {
                        let san_tid = sanitize_id(tid);
                        let ok = b.next_reg("rok");
                        b.emit(&format!(
                            "{ok} = call i1 @verent_check_{san_tid}(ptr %fault_slot, {ret_ty} {ret_val})"
                        ));
                        b.emit_propagate_if_false(&ok, &ret_ty, "ret_chk");
                    }
                    b.term(&format!("ret {ret_ty} {ret_val}"));
                }
            }
        }
        if !b.terminated {
            b.term(&format!("ret {ret_ty} zeroinitializer"));
        }
        self.functions_ir.push_str(&b.finish(&sig));
        Ok(())
    }

    fn emit_expr(
        &mut self,
        b: &mut FnBuilder,
        expr: &Expr,
        locals: &BTreeMap<String, (String, LlvmValType)>,
        expected: Option<&TypeRef>,
        fn_ret_ty: &str,
    ) -> Result<(String, LlvmValType), Diagnostic> {
        let inferred_ty = self.infer_expr_type(expr, locals, expected);
        let lty = self.llvm_val_type(&inferred_ty);
        match expr {
            Expr::Read(id) => {
                let (slot, ty) = &locals[id];
                let reg = b.next_reg("rd");
                let rty = self.llvm_val_type(ty);
                b.emit(&format!("{reg} = load {rty}, ptr {slot}"));
                Ok((reg, ty.clone()))
            }
            Expr::Int { ty, value } => {
                let val: i128 = value.parse().expect("validated integer literal");
                Ok((val.to_string(), LlvmValType::Prim(*ty)))
            }
            Expr::Bool(flag) => Ok((
                if *flag { "1".into() } else { "0".into() },
                LlvmValType::Prim(Primitive::Bool),
            )),
            Expr::Unit => Ok(("0".into(), LlvmValType::Prim(Primitive::Unit))),
            Expr::Widen { ty, value } => {
                let (sval, sty) = self.emit_expr(b, value, locals, None, fn_ret_ty)?;
                let src_prim = self.val_type_to_prim(&sty);
                let out = self.emit_widen_int(b, src_prim, *ty, &sval);
                Ok((out, LlvmValType::Prim(*ty)))
            }
            Expr::Convert { ty, value } => {
                let (sval, sty) = self.emit_expr(b, value, locals, None, fn_ret_ty)?;
                let src_prim = self.val_type_to_prim(&sty);
                let src_lty = llvm_prim(src_prim);
                let (smin, smax) = src_prim.integer_bounds().expect("integer bounds");
                let (tmin, tmax) = ty.integer_bounds().expect("integer bounds");
                let signed_src = is_signed_prim(src_prim);
                if smin < tmin {
                    let lt_op = if signed_src { "slt" } else { "ult" };
                    let bad = b.next_reg("cmin");
                    b.emit(&format!("{bad} = icmp {lt_op} {src_lty} {sval}, {tmin}"));
                    b.emit_fault_if_true(&bad, FAULT_CONVERSION, fn_ret_ty, "conv_min");
                }
                if smax > tmax {
                    let gt_op = if signed_src { "sgt" } else { "ugt" };
                    let bad = b.next_reg("cmax");
                    b.emit(&format!("{bad} = icmp {gt_op} {src_lty} {sval}, {tmax}"));
                    b.emit_fault_if_true(&bad, FAULT_CONVERSION, fn_ret_ty, "conv_max");
                }
                let sbits = prim_bits(src_prim);
                let tbits = prim_bits(*ty);
                let dst_lty = llvm_prim(*ty);
                let res = match tbits.cmp(&sbits) {
                    std::cmp::Ordering::Less => {
                        let r = b.next_reg("trunc");
                        b.emit(&format!("{r} = trunc {src_lty} {sval} to {dst_lty}"));
                        r
                    }
                    std::cmp::Ordering::Greater => {
                        let ext = if signed_src { "sext" } else { "zext" };
                        let r = b.next_reg("ext");
                        b.emit(&format!("{r} = {ext} {src_lty} {sval} to {dst_lty}"));
                        r
                    }
                    std::cmp::Ordering::Equal => sval,
                };
                Ok((res, LlvmValType::Prim(*ty)))
            }
            Expr::Binary { op, left, right } => match op {
                Op::And | Op::Or => {
                    let slot = b.alloca("i1", "bool");
                    let (lval, _) = self.emit_expr(b, left, locals, None, fn_ret_ty)?;
                    let short_lbl = b.next_lbl("short");
                    let rhs_lbl = b.next_lbl("rhs");
                    let merge_lbl = b.next_lbl("merge");
                    if *op == Op::And {
                        b.term(&format!(
                            "br i1 {lval}, label %{rhs_lbl}, label %{short_lbl}"
                        ));
                    } else {
                        b.term(&format!(
                            "br i1 {lval}, label %{short_lbl}, label %{rhs_lbl}"
                        ));
                    }
                    b.label(&short_lbl);
                    let short_lit = if *op == Op::And { "0" } else { "1" };
                    b.emit(&format!("store i1 {short_lit}, ptr {slot}"));
                    b.term(&format!("br label %{merge_lbl}"));

                    b.label(&rhs_lbl);
                    let (rval, _) = self.emit_expr(b, right, locals, None, fn_ret_ty)?;
                    b.emit(&format!("store i1 {rval}, ptr {slot}"));
                    b.term(&format!("br label %{merge_lbl}"));

                    b.label(&merge_lbl);
                    let res = b.next_reg("bres");
                    b.emit(&format!("{res} = load i1, ptr {slot}"));
                    Ok((res, LlvmValType::Prim(Primitive::Bool)))
                }
                Op::Eq => {
                    let lt = self.infer_expr_type(left, locals, None);
                    let rt = self.infer_expr_type(right, locals, None);
                    let unified = self.unify_types(&lt, &rt);
                    let exp_ref = match &unified {
                        LlvmValType::Prim(p) => Some(TypeRef::Primitive(*p)),
                        LlvmValType::Named(id) => Some(TypeRef::Named(id.clone())),
                        LlvmValType::ArrayLit { .. } => None,
                    };
                    let (lval, _) = self.emit_expr(b, left, locals, exp_ref.as_ref(), fn_ret_ty)?;
                    let (rval, _) =
                        self.emit_expr(b, right, locals, exp_ref.as_ref(), fn_ret_ty)?;
                    let eq_reg = self.emit_eq_values(b, &unified, &lval, &rval);
                    Ok((eq_reg, LlvmValType::Prim(Primitive::Bool)))
                }
                Op::Lt | Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let (lval, lt) = self.emit_expr(b, left, locals, None, fn_ret_ty)?;
                    let (rval, _) = self.emit_expr(b, right, locals, None, fn_ret_ty)?;
                    let prim = self.val_type_to_prim(&lt);
                    let res = self.emit_int_binary(b, *op, prim, &lval, &rval, None, fn_ret_ty);
                    let res_ty = if *op == Op::Lt {
                        LlvmValType::Prim(Primitive::Bool)
                    } else {
                        lt
                    };
                    Ok((res, res_ty))
                }
            },
            Expr::Call {
                function: callee_id,
                args,
            } => {
                let callee = self.funcs_by_id[callee_id.as_str()];
                let mut arg_vals = Vec::with_capacity(args.len());
                for (arg, param) in args.iter().zip(&callee.params) {
                    let (aval, _) = self.emit_expr(b, arg, locals, Some(&param.ty), fn_ret_ty)?;
                    arg_vals.push((self.llvm_type_ref(&param.ty), aval));
                }
                let call_ret_ty = self.llvm_type_ref(&callee.result);
                let san_callee = sanitize_id(callee_id);
                let res = b.next_reg("call");
                let mut call_line =
                    format!("{res} = call {call_ret_ty} @verent_fn_{san_callee}(ptr %fault_slot");
                for (aty, aval) in arg_vals {
                    let _ = write!(call_line, ", {aty} {aval}");
                }
                call_line.push(')');
                b.emit(&call_line);
                b.emit_propagate_fault_slot(fn_ret_ty, "callee");
                Ok((res, LlvmValType::from_type_ref(&callee.result)))
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let slot = b.alloca(&lty, "if");
                let (cval, _) = self.emit_expr(b, condition, locals, None, fn_ret_ty)?;
                let then_lbl = b.next_lbl("then");
                let else_lbl = b.next_lbl("else");
                let merge_lbl = b.next_lbl("if_merge");
                b.term(&format!(
                    "br i1 {cval}, label %{then_lbl}, label %{else_lbl}"
                ));

                let branch_expected = match &inferred_ty {
                    LlvmValType::Prim(p) => Some(TypeRef::Primitive(*p)),
                    LlvmValType::Named(id) => Some(TypeRef::Named(id.clone())),
                    LlvmValType::ArrayLit { .. } => expected.cloned(),
                };

                b.label(&then_lbl);
                let (tval, _) =
                    self.emit_expr(b, then_branch, locals, branch_expected.as_ref(), fn_ret_ty)?;
                b.emit(&format!("store {lty} {tval}, ptr {slot}"));
                b.term(&format!("br label %{merge_lbl}"));

                b.label(&else_lbl);
                let (eval, _) =
                    self.emit_expr(b, else_branch, locals, branch_expected.as_ref(), fn_ret_ty)?;
                b.emit(&format!("store {lty} {eval}, ptr {slot}"));
                b.term(&format!("br label %{merge_lbl}"));

                b.label(&merge_lbl);
                let res = b.next_reg("ifres");
                b.emit(&format!("{res} = load {lty}, ptr {slot}"));
                Ok((res, inferred_ty))
            }
            Expr::ArrayLit { elem_ty, items } => {
                let elem_lty = self.llvm_type_ref(elem_ty);
                let arr_lty = format!("[{} x {elem_lty}]", items.len());
                let slot = b.alloca(&arr_lty, "arrlit");
                let mut item_vals = Vec::with_capacity(items.len());
                for item in items {
                    let (iv, _) = self.emit_expr(b, item, locals, Some(elem_ty), fn_ret_ty)?;
                    item_vals.push(iv);
                }
                b.emit(&format!("store {arr_lty} zeroinitializer, ptr {slot}"));
                for (i, iv) in item_vals.into_iter().enumerate() {
                    let ep = b.next_reg("aep");
                    b.emit(&format!(
                        "{ep} = getelementptr inbounds {arr_lty}, ptr {slot}, i32 0, i64 {i}"
                    ));
                    b.emit(&format!("store {elem_lty} {iv}, ptr {ep}"));
                }
                let res = b.next_reg("arrv");
                b.emit(&format!("{res} = load {arr_lty}, ptr {slot}"));
                Ok((res, inferred_ty))
            }
            Expr::Index { array, index } => {
                let (aval, aty) = self.emit_expr(b, array, locals, None, fn_ret_ty)?;
                let len = match &aty {
                    LlvmValType::Named(tid) => match &self.types_by_id[tid.as_str()].l1 {
                        Some(L1Type::Array { len, .. }) => *len,
                        _ => unreachable!("validated array"),
                    },
                    LlvmValType::ArrayLit { len, .. } => *len,
                    LlvmValType::Prim(_) => unreachable!("validated array"),
                };
                let arr_lty = self.llvm_val_type(&aty);
                let arr_slot = b.alloca(&arr_lty, "idxarr");
                b.emit(&format!("store {arr_lty} {aval}, ptr {arr_slot}"));

                let (ival, ity) = self.emit_expr(b, index, locals, None, fn_ret_ty)?;
                let idx_prim = self.val_type_to_prim(&ity);
                let idx_lty = llvm_prim(idx_prim);
                if is_signed_prim(idx_prim) {
                    let neg = b.next_reg("idx_neg");
                    b.emit(&format!("{neg} = icmp slt {idx_lty} {ival}, 0"));
                    b.emit_fault_if_true(&neg, FAULT_OUT_OF_BOUNDS, fn_ret_ty, "oob_neg");
                }
                let idx64 = if prim_bits(idx_prim) < 64 {
                    let z = b.next_reg("idx64");
                    b.emit(&format!("{z} = zext {idx_lty} {ival} to i64"));
                    z
                } else {
                    ival
                };
                let oob = b.next_reg("oob");
                b.emit(&format!("{oob} = icmp uge i64 {idx64}, {len}"));
                b.emit_fault_if_true(&oob, FAULT_OUT_OF_BOUNDS, fn_ret_ty, "oob_hi");

                let ep = b.next_reg("ep");
                let res = b.next_reg("elem");
                b.emit(&format!(
                    "{ep} = getelementptr inbounds {arr_lty}, ptr {arr_slot}, i32 0, i64 {idx64}"
                ));
                b.emit(&format!("{res} = load {lty}, ptr {ep}"));
                Ok((res, inferred_ty))
            }
            Expr::RecordLit { ty, fields } => {
                let L1Type::Record { fields: def_fields } = self.types_by_id[ty.as_str()]
                    .l1
                    .as_ref()
                    .expect("validated record")
                else {
                    unreachable!("validated record")
                };
                let def_map: BTreeMap<&str, (usize, &TypeRef)> = def_fields
                    .iter()
                    .enumerate()
                    .map(|(idx, f)| (f.name.as_str(), (idx, &f.ty)))
                    .collect();
                let mut fvals = Vec::with_capacity(fields.len());
                for finit in fields {
                    let (idx, fref) = def_map[finit.field.as_str()];
                    let (fv, _) = self.emit_expr(b, &finit.value, locals, Some(fref), fn_ret_ty)?;
                    fvals.push((idx, self.llvm_type_ref(fref), fv));
                }
                let slot = b.alloca(&lty, "reclit");
                b.emit(&format!("store {lty} zeroinitializer, ptr {slot}"));
                for (idx, f_lty, fv) in fvals {
                    let fp = b.next_reg("rfp");
                    b.emit(&format!(
                        "{fp} = getelementptr inbounds {lty}, ptr {slot}, i32 0, i32 {idx}"
                    ));
                    b.emit(&format!("store {f_lty} {fv}, ptr {fp}"));
                }
                let res = b.next_reg("recv");
                b.emit(&format!("{res} = load {lty}, ptr {slot}"));
                Ok((res, inferred_ty))
            }
            Expr::Field { record, field } => {
                let (rval, rty) = self.emit_expr(b, record, locals, None, fn_ret_ty)?;
                let LlvmValType::Named(tid) = &rty else {
                    unreachable!("validated record")
                };
                let Some(L1Type::Record { fields }) = &self.types_by_id[tid.as_str()].l1 else {
                    unreachable!("validated record")
                };
                let field_idx = fields
                    .iter()
                    .position(|f| f.name == *field)
                    .expect("validated field");
                let r_lty = self.llvm_val_type(&rty);
                let res = b.next_reg("fld");
                b.emit(&format!("{res} = extractvalue {r_lty} {rval}, {field_idx}"));
                Ok((res, inferred_ty))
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
                let (tag_idx, payload_slot) = self.enum_layouts[ty.as_str()].variants[variant];
                let pval = if let (Some(pexpr), Some(pref)) = (payload, p_ref) {
                    let (pv, _) = self.emit_expr(b, pexpr, locals, Some(pref), fn_ret_ty)?;
                    Some((self.llvm_type_ref(pref), pv))
                } else {
                    None
                };
                let slot = b.alloca(&lty, "varlit");
                b.emit(&format!("store {lty} zeroinitializer, ptr {slot}"));
                let tp = b.next_reg("vtp");
                b.emit(&format!(
                    "{tp} = getelementptr inbounds {lty}, ptr {slot}, i32 0, i32 0"
                ));
                b.emit(&format!("store i32 {tag_idx}, ptr {tp}"));
                if let (Some((p_lty, pv)), Some(slot_idx)) = (pval, payload_slot) {
                    let pp = b.next_reg("vpp");
                    b.emit(&format!(
                        "{pp} = getelementptr inbounds {lty}, ptr {slot}, i32 0, i32 {slot_idx}"
                    ));
                    b.emit(&format!("store {p_lty} {pv}, ptr {pp}"));
                }
                let res = b.next_reg("varv");
                b.emit(&format!("{res} = load {lty}, ptr {slot}"));
                Ok((res, inferred_ty))
            }
            Expr::Match { scrutinee, arms } => {
                let (sval, sty) = self.emit_expr(b, scrutinee, locals, None, fn_ret_ty)?;
                let LlvmValType::Named(enum_id) = &sty else {
                    unreachable!("validated enum")
                };
                let s_lty = self.llvm_val_type(&sty);
                let tag = b.next_reg("mtag");
                b.emit(&format!("{tag} = extractvalue {s_lty} {sval}, 0"));

                let res_slot = b.alloca(&lty, "match_res");
                let def_lbl = b.next_lbl("match_def");
                let merge_lbl = b.next_lbl("match_merge");

                let mut cases = Vec::with_capacity(arms.len());
                let mut arm_lbls = Vec::with_capacity(arms.len());
                for (i, arm) in arms.iter().enumerate() {
                    let (tag_idx, _) = self.enum_layouts[enum_id.as_str()].variants[&arm.variant];
                    let lbl = b.next_lbl(&format!("marm_{i}"));
                    cases.push(format!("i32 {tag_idx}, label %{lbl}"));
                    arm_lbls.push(lbl);
                }
                b.term(&format!(
                    "switch i32 {tag}, label %{def_lbl} [ {} ]",
                    cases.join(" ")
                ));

                b.label(&def_lbl);
                b.emit(&format!("store i32 {FAULT_REFINEMENT}, ptr %fault_slot"));
                b.term(&format!("ret {fn_ret_ty} zeroinitializer"));

                let branch_expected = match &inferred_ty {
                    LlvmValType::Prim(p) => Some(TypeRef::Primitive(*p)),
                    LlvmValType::Named(id) => Some(TypeRef::Named(id.clone())),
                    LlvmValType::ArrayLit { .. } => expected.cloned(),
                };

                for (arm, lbl) in arms.iter().zip(arm_lbls) {
                    b.label(&lbl);
                    let mut arm_locals = locals.clone();
                    if let Some(binding) = &arm.binding {
                        let (_, Some(slot_idx)) =
                            self.enum_layouts[enum_id.as_str()].variants[&arm.variant]
                        else {
                            unreachable!("payload slot expected")
                        };
                        let b_lty = self.llvm_type_ref(&binding.ty);
                        let b_slot = b.alloca(&b_lty, &format!("mb_{}", sanitize_id(&binding.id)));
                        let pv = b.next_reg("mpay");
                        b.emit(&format!("{pv} = extractvalue {s_lty} {sval}, {slot_idx}"));
                        b.emit(&format!("store {b_lty} {pv}, ptr {b_slot}"));
                        arm_locals.insert(
                            binding.id.clone(),
                            (b_slot, LlvmValType::from_type_ref(&binding.ty)),
                        );
                    }
                    let (aval, _) = self.emit_expr(
                        b,
                        &arm.body,
                        &arm_locals,
                        branch_expected.as_ref(),
                        fn_ret_ty,
                    )?;
                    b.emit(&format!("store {lty} {aval}, ptr {res_slot}"));
                    b.term(&format!("br label %{merge_lbl}"));
                }

                b.label(&merge_lbl);
                let res = b.next_reg("mres");
                b.emit(&format!("{res} = load {lty}, ptr {res_slot}"));
                Ok((res, inferred_ty))
            }
        }
    }

    fn emit_pred(
        &mut self,
        b: &mut FnBuilder,
        pred: &Pred,
        locals: &BTreeMap<String, (String, LlvmValType)>,
        fn_ret_ty: &str,
    ) -> Result<(String, LlvmValType), Diagnostic> {
        match pred {
            Pred::Param(id) => {
                let (slot, ty) = &locals[id];
                let rty = self.llvm_val_type(ty);
                let reg = b.next_reg("prd");
                b.emit(&format!("{reg} = load {rty}, ptr {slot}"));
                Ok((reg, ty.clone()))
            }
            Pred::Result => unreachable!("invariant predicates do not reference result"),
            Pred::Int { ty, value } => {
                let val: i128 = value.parse().expect("validated literal");
                Ok((val.to_string(), LlvmValType::Prim(*ty)))
            }
            Pred::Bool(flag) => Ok((
                if *flag { "1".into() } else { "0".into() },
                LlvmValType::Prim(Primitive::Bool),
            )),
            Pred::Unit => Ok(("0".into(), LlvmValType::Prim(Primitive::Unit))),
            Pred::Not(inner) => {
                let (iv, _) = self.emit_pred(b, inner, locals, fn_ret_ty)?;
                let res = b.next_reg("pnot");
                b.emit(&format!("{res} = xor i1 {iv}, 1"));
                Ok((res, LlvmValType::Prim(Primitive::Bool)))
            }
            Pred::Implies { left, right } => {
                let slot = b.alloca("i1", "pimp");
                let (lv, _) = self.emit_pred(b, left, locals, fn_ret_ty)?;
                let short_lbl = b.next_lbl("pimp_t");
                let rhs_lbl = b.next_lbl("pimp_rhs");
                let merge_lbl = b.next_lbl("pimp_merge");
                b.term(&format!("br i1 {lv}, label %{rhs_lbl}, label %{short_lbl}"));

                b.label(&short_lbl);
                b.emit(&format!("store i1 1, ptr {slot}"));
                b.term(&format!("br label %{merge_lbl}"));

                b.label(&rhs_lbl);
                let (rv, _) = self.emit_pred(b, right, locals, fn_ret_ty)?;
                b.emit(&format!("store i1 {rv}, ptr {slot}"));
                b.term(&format!("br label %{merge_lbl}"));

                b.label(&merge_lbl);
                let res = b.next_reg("pimpr");
                b.emit(&format!("{res} = load i1, ptr {slot}"));
                Ok((res, LlvmValType::Prim(Primitive::Bool)))
            }
            Pred::Widen { ty, value } => {
                let (sv, sty) = self.emit_pred(b, value, locals, fn_ret_ty)?;
                let src_prim = self.val_type_to_prim(&sty);
                let out = self.emit_widen_int(b, src_prim, *ty, &sv);
                Ok((out, LlvmValType::Prim(*ty)))
            }
            Pred::Binary { op, left, right } => match op {
                Op::And | Op::Or => {
                    let slot = b.alloca("i1", "pbool");
                    let (lv, _) = self.emit_pred(b, left, locals, fn_ret_ty)?;
                    let short_lbl = b.next_lbl("pshort");
                    let rhs_lbl = b.next_lbl("prhs");
                    let merge_lbl = b.next_lbl("pmerge");
                    if *op == Op::And {
                        b.term(&format!("br i1 {lv}, label %{rhs_lbl}, label %{short_lbl}"));
                    } else {
                        b.term(&format!("br i1 {lv}, label %{short_lbl}, label %{rhs_lbl}"));
                    }
                    b.label(&short_lbl);
                    let short_lit = if *op == Op::And { "0" } else { "1" };
                    b.emit(&format!("store i1 {short_lit}, ptr {slot}"));
                    b.term(&format!("br label %{merge_lbl}"));

                    b.label(&rhs_lbl);
                    let (rv, _) = self.emit_pred(b, right, locals, fn_ret_ty)?;
                    b.emit(&format!("store i1 {rv}, ptr {slot}"));
                    b.term(&format!("br label %{merge_lbl}"));

                    b.label(&merge_lbl);
                    let res = b.next_reg("pboolr");
                    b.emit(&format!("{res} = load i1, ptr {slot}"));
                    Ok((res, LlvmValType::Prim(Primitive::Bool)))
                }
                Op::Eq => {
                    let (lv, lt) = self.emit_pred(b, left, locals, fn_ret_ty)?;
                    let (rv, _) = self.emit_pred(b, right, locals, fn_ret_ty)?;
                    let eq = self.emit_eq_values(b, &lt, &lv, &rv);
                    Ok((eq, LlvmValType::Prim(Primitive::Bool)))
                }
                Op::Lt | Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let (lv, lt) = self.emit_pred(b, left, locals, fn_ret_ty)?;
                    let (rv, _) = self.emit_pred(b, right, locals, fn_ret_ty)?;
                    let prim = self.val_type_to_prim(&lt);
                    let res = self.emit_int_binary(
                        b,
                        *op,
                        prim,
                        &lv,
                        &rv,
                        Some(FAULT_INVARIANT),
                        fn_ret_ty,
                    );
                    let res_ty = if *op == Op::Lt {
                        LlvmValType::Prim(Primitive::Bool)
                    } else {
                        lt
                    };
                    Ok((res, res_ty))
                }
            },
        }
    }

    fn emit_widen_int(
        &self,
        b: &mut FnBuilder,
        src: Primitive,
        dst: Primitive,
        val: &str,
    ) -> String {
        let sbits = prim_bits(src);
        let tbits = prim_bits(dst);
        if sbits == tbits {
            return val.to_owned();
        }
        let op = if is_signed_prim(src) { "sext" } else { "zext" };
        let res = b.next_reg("widen");
        b.emit(&format!(
            "{res} = {op} {} {val} to {}",
            llvm_prim(src),
            llvm_prim(dst)
        ));
        res
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_int_binary(
        &mut self,
        b: &mut FnBuilder,
        op: Op,
        prim: Primitive,
        lval: &str,
        rval: &str,
        fault_override: Option<u32>,
        fn_ret_ty: &str,
    ) -> String {
        let bits = prim_bits(prim);
        let lty = llvm_prim(prim);
        let signed = is_signed_prim(prim);
        match op {
            Op::Lt => {
                let cmp = if signed { "slt" } else { "ult" };
                let res = b.next_reg("lt");
                b.emit(&format!("{res} = icmp {cmp} {lty} {lval}, {rval}"));
                res
            }
            Op::Add | Op::Sub | Op::Mul => {
                let prefix = if signed { 's' } else { 'u' };
                let stem = match op {
                    Op::Add => "add",
                    Op::Sub => "sub",
                    Op::Mul => "mul",
                    _ => unreachable!(),
                };
                let intr = format!("{prefix}{stem}");
                self.used_overflow_intrinsics.insert((intr.clone(), bits));
                let pair = b.next_reg("ovpair");
                let val = b.next_reg("val");
                let ov = b.next_reg("ov");
                b.emit(&format!(
                    "{pair} = call {{ {lty}, i1 }} @llvm.{intr}.with.overflow.i{bits}({lty} {lval}, {lty} {rval})"
                ));
                b.emit(&format!("{val} = extractvalue {{ {lty}, i1 }} {pair}, 0"));
                b.emit(&format!("{ov} = extractvalue {{ {lty}, i1 }} {pair}, 1"));
                b.emit_fault_if_true(
                    &ov,
                    fault_override.unwrap_or(FAULT_OVERFLOW),
                    fn_ret_ty,
                    "arith_ov",
                );
                val
            }
            Op::Div => {
                let is_zero = b.next_reg("divz");
                b.emit(&format!("{is_zero} = icmp eq {lty} {rval}, 0"));
                b.emit_fault_if_true(
                    &is_zero,
                    fault_override.unwrap_or(FAULT_DIVISION_BY_ZERO),
                    fn_ret_ty,
                    "div_zero",
                );
                if signed {
                    let (min_val, _) = prim.integer_bounds().expect("integer bounds");
                    let is_min = b.next_reg("is_min");
                    let is_neg1 = b.next_reg("is_neg1");
                    let min_ov = b.next_reg("min_ov");
                    b.emit(&format!("{is_min} = icmp eq {lty} {lval}, {min_val}"));
                    b.emit(&format!("{is_neg1} = icmp eq {lty} {rval}, -1"));
                    b.emit(&format!("{min_ov} = and i1 {is_min}, {is_neg1}"));
                    b.emit_fault_if_true(
                        &min_ov,
                        fault_override.unwrap_or(FAULT_OVERFLOW),
                        fn_ret_ty,
                        "div_ov",
                    );
                }
                let div_op = if signed { "sdiv" } else { "udiv" };
                let q = b.next_reg("quot");
                b.emit(&format!("{q} = {div_op} {lty} {lval}, {rval}"));
                q
            }
            Op::Eq | Op::And | Op::Or => unreachable!("non-arithmetic op"),
        }
    }

    fn emit_harness_main(&mut self, fn_id: &str) {
        let func = self.funcs_by_id[fn_id];
        self.emit_parse_int_helper();
        self.emit_json_printers(&func.result);

        let mut b = FnBuilder::new();
        let expected_argc = func.params.len() + 1;
        let argc_bad = b.next_reg("argc_bad");
        b.emit(&format!("{argc_bad} = icmp ne i32 %argc, {expected_argc}"));
        let arity_lbl = b.next_lbl("arity_err");
        let args_ok_lbl = b.next_lbl("args_start");
        b.term(&format!(
            "br i1 {argc_bad}, label %{arity_lbl}, label %{args_ok_lbl}"
        ));

        b.label(&arity_lbl);
        let err_fmt = self.str_gep("{\"code\":\"%s\",\"function\":\"%s\"}\n");
        let arity_str = self.str_gep("arity");
        let fn_id_str = self.str_gep(fn_id);
        let fp0 = b.next_reg("stderr");
        b.emit(&format!("{fp0} = load ptr, ptr @stderr"));
        b.emit(&format!(
            "call i32 (ptr, ptr, ...) @fprintf(ptr {fp0}, ptr {err_fmt}, ptr {arity_str}, ptr {fn_id_str})"
        ));
        b.term("ret i32 1");

        b.label(&args_ok_lbl);
        let mut call_args = Vec::with_capacity(func.params.len());
        let bad_lit_lbl = b.next_lbl("bad_lit");
        let mut need_bad_lit = false;

        for (i, p) in func.params.iter().enumerate() {
            let arg_idx = i + 1;
            let ap = b.next_reg("argvp");
            let astr = b.next_reg("argstr");
            b.emit(&format!(
                "{ap} = getelementptr inbounds ptr, ptr %argv, i64 {arg_idx}"
            ));
            b.emit(&format!("{astr} = load ptr, ptr {ap}"));
            let prim = self.resolve_primitive(&p.ty);
            let p_lty = self.llvm_type_ref(&p.ty);
            match prim {
                Primitive::Bool => {
                    need_bad_lit = true;
                    let true_s = self.str_gep("true");
                    let false_s = self.str_gep("false");
                    let c_true = b.next_reg("ctrue");
                    let is_true = b.next_reg("istrue");
                    let check_false = b.next_lbl("chk_false");
                    let bool_ok = b.next_lbl("bool_ok");
                    let bslot = b.alloca("i1", "argb");
                    b.emit(&format!(
                        "{c_true} = call i32 @strcmp(ptr {astr}, ptr {true_s})"
                    ));
                    b.emit(&format!("{is_true} = icmp eq i32 {c_true}, 0"));
                    b.emit(&format!("store i1 1, ptr {bslot}"));
                    b.term(&format!(
                        "br i1 {is_true}, label %{bool_ok}, label %{check_false}"
                    ));

                    b.label(&check_false);
                    let c_false = b.next_reg("cfalse");
                    let is_false = b.next_reg("isfalse");
                    b.emit(&format!(
                        "{c_false} = call i32 @strcmp(ptr {astr}, ptr {false_s})"
                    ));
                    b.emit(&format!("{is_false} = icmp eq i32 {c_false}, 0"));
                    b.emit(&format!("store i1 0, ptr {bslot}"));
                    b.term(&format!(
                        "br i1 {is_false}, label %{bool_ok}, label %{bad_lit_lbl}"
                    ));

                    b.label(&bool_ok);
                    let bv = b.next_reg("bv");
                    b.emit(&format!("{bv} = load i1, ptr {bslot}"));
                    call_args.push((p_lty, bv));
                }
                Primitive::Unit => {
                    need_bad_lit = true;
                    let unit_s = self.str_gep("()");
                    let cmp = b.next_reg("cunit");
                    let is_unit = b.next_reg("isunit");
                    let unit_ok = b.next_lbl("unit_ok");
                    b.emit(&format!(
                        "{cmp} = call i32 @strcmp(ptr {astr}, ptr {unit_s})"
                    ));
                    b.emit(&format!("{is_unit} = icmp eq i32 {cmp}, 0"));
                    b.term(&format!(
                        "br i1 {is_unit}, label %{unit_ok}, label %{bad_lit_lbl}"
                    ));
                    b.label(&unit_ok);
                    call_args.push((p_lty, "0".into()));
                }
                _ => {
                    need_bad_lit = true;
                    let (min_v, max_v) = prim.integer_bounds().expect("integer bounds");
                    let signed_flag = if is_signed_prim(prim) { "1" } else { "0" };
                    let min_i64 = min_v as i64;
                    let max_i64 = max_v as u64 as i64;
                    let out64 = b.alloca("i64", "raw64");
                    let ok = b.next_reg("intok");
                    let int_ok_lbl = b.next_lbl("int_ok");
                    b.emit(&format!(
                        "{ok} = call i1 @verent_parse_int(ptr {astr}, i1 {signed_flag}, i64 {min_i64}, i64 {max_i64}, ptr {out64})"
                    ));
                    b.term(&format!(
                        "br i1 {ok}, label %{int_ok_lbl}, label %{bad_lit_lbl}"
                    ));

                    b.label(&int_ok_lbl);
                    let raw = b.next_reg("raw");
                    b.emit(&format!("{raw} = load i64, ptr {out64}"));
                    let bits = prim_bits(prim);
                    let final_val = if bits < 64 {
                        let tr = b.next_reg("tr");
                        b.emit(&format!("{tr} = trunc i64 {raw} to i{bits}"));
                        tr
                    } else {
                        raw
                    };
                    call_args.push((p_lty, final_val));
                }
            }
        }

        let call_lbl = b.next_lbl("do_call");
        b.term(&format!("br label %{call_lbl}"));

        if need_bad_lit {
            b.label(&bad_lit_lbl);
            let bad_lit_s = self.str_gep("invalid_literal");
            let fp = b.next_reg("stderr");
            b.emit(&format!("{fp} = load ptr, ptr @stderr"));
            b.emit(&format!(
                "call i32 (ptr, ptr, ...) @fprintf(ptr {fp}, ptr {err_fmt}, ptr {bad_lit_s}, ptr {fn_id_str})"
            ));
            b.term("ret i32 1");
        }

        b.label(&call_lbl);
        let fault_slot = b.alloca("i32", "fault");
        b.emit(&format!("store i32 0, ptr {fault_slot}"));
        let san_fn = sanitize_id(fn_id);
        let ret_ty = self.llvm_type_ref(&func.result);
        let res = b.next_reg("res");
        let mut call_line = format!("{res} = call {ret_ty} @verent_fn_{san_fn}(ptr {fault_slot}");
        for (aty, aval) in call_args {
            let _ = write!(call_line, ", {aty} {aval}");
        }
        call_line.push(')');
        b.emit(&call_line);

        let fc = b.next_reg("fc");
        let faulted = b.next_reg("faulted");
        let fault_lbl = b.next_lbl("harness_fault");
        let ok_lbl = b.next_lbl("harness_ok");
        b.emit(&format!("{fc} = load i32, ptr {fault_slot}"));
        b.emit(&format!("{faulted} = icmp ne i32 {fc}, 0"));
        b.term(&format!(
            "br i1 {faulted}, label %{fault_lbl}, label %{ok_lbl}"
        ));

        b.label(&fault_lbl);
        let f_ov = self.str_gep("overflow");
        let f_dz = self.str_gep("division_by_zero");
        let f_cv = self.str_gep("conversion");
        let f_rf = self.str_gep("refinement");
        let f_ob = self.str_gep("out_of_bounds");
        let f_iv = self.str_gep("invariant");
        let f_ll = self.str_gep("loop_limit");
        let f_uk = self.str_gep("unknown");
        let fslot = b.alloca("ptr", "fname");
        let sw_def = b.next_lbl("sw_uk");
        let sw_done = b.next_lbl("sw_done");
        let mut sw_cases = Vec::new();
        let fault_strs = [
            (FAULT_OVERFLOW, f_ov),
            (FAULT_DIVISION_BY_ZERO, f_dz),
            (FAULT_CONVERSION, f_cv),
            (FAULT_REFINEMENT, f_rf),
            (FAULT_OUT_OF_BOUNDS, f_ob),
            (FAULT_INVARIANT, f_iv),
            (FAULT_LOOP_LIMIT, f_ll),
        ];
        for (code, _) in &fault_strs {
            sw_cases.push(format!("i32 {code}, label %sw_f_{code}"));
        }
        b.term(&format!(
            "switch i32 {fc}, label %{sw_def} [ {} ]",
            sw_cases.join(" ")
        ));
        for (code, ptr_expr) in fault_strs {
            b.label(&format!("sw_f_{code}"));
            b.emit(&format!("store ptr {ptr_expr}, ptr {fslot}"));
            b.term(&format!("br label %{sw_done}"));
        }
        b.label(&sw_def);
        b.emit(&format!("store ptr {f_uk}, ptr {fslot}"));
        b.term(&format!("br label %{sw_done}"));

        b.label(&sw_done);
        let fname = b.next_reg("fnm");
        let fp2 = b.next_reg("stderr");
        b.emit(&format!("{fname} = load ptr, ptr {fslot}"));
        b.emit(&format!("{fp2} = load ptr, ptr @stderr"));
        b.emit(&format!(
            "call i32 (ptr, ptr, ...) @fprintf(ptr {fp2}, ptr {err_fmt}, ptr {fname}, ptr {fn_id_str})"
        ));
        b.term("ret i32 1");

        b.label(&ok_lbl);
        let val_prefix = self.str_gep("{\"value\":");
        let val_suffix = self.str_gep("}\n");
        b.emit(&format!("call i32 (ptr, ...) @printf(ptr {val_prefix})"));
        b.emit(&format!("call void @verent_print_result({ret_ty} {res})"));
        b.emit(&format!("call i32 (ptr, ...) @printf(ptr {val_suffix})"));
        b.term("ret i32 0");

        self.functions_ir
            .push_str(&b.finish("define i32 @main(i32 %argc, ptr %argv)"));
    }

    fn emit_parse_int_helper(&mut self) {
        self.used_overflow_intrinsics.insert(("umul".into(), 64));
        self.used_overflow_intrinsics.insert(("uadd".into(), 64));
        self.functions_ir.push_str(
            "define internal i1 @verent_parse_int(ptr %s, i1 %is_signed, i64 %min_v, i64 %max_v, ptr %out) {\n\
             entry:\n\
               %b0 = load i8, ptr %s\n\
               %empty = icmp eq i8 %b0, 0\n\
               br i1 %empty, label %fail, label %check_neg\n\
             check_neg:\n\
               %is_minus = icmp eq i8 %b0, 45\n\
               br i1 %is_minus, label %neg_branch, label %pos_branch\n\
             neg_branch:\n\
               br i1 %is_signed, label %neg_advance, label %fail\n\
             neg_advance:\n\
               %p_neg = getelementptr inbounds i8, ptr %s, i64 1\n\
               %b1 = load i8, ptr %p_neg\n\
               %only_minus = icmp eq i8 %b1, 0\n\
               br i1 %only_minus, label %fail, label %lead_check\n\
             pos_branch:\n\
               br label %lead_check\n\
             lead_check:\n\
               %p0 = phi ptr [ %p_neg, %neg_advance ], [ %s, %pos_branch ]\n\
               %neg = phi i1 [ 1, %neg_advance ], [ 0, %pos_branch ]\n\
               %d0 = load i8, ptr %p0\n\
               %is_zero = icmp eq i8 %d0, 48\n\
               br i1 %is_zero, label %zero_lead, label %loop_pre\n\
             zero_lead:\n\
               %p_after0 = getelementptr inbounds i8, ptr %p0, i64 1\n\
               %d1 = load i8, ptr %p_after0\n\
               %extra_after_zero = icmp ne i8 %d1, 0\n\
               br i1 %extra_after_zero, label %fail, label %check_neg_zero\n\
             check_neg_zero:\n\
               br i1 %neg, label %fail, label %loop_pre\n\
             loop_pre:\n\
               br label %loop\n\
             loop:\n\
               %p = phi ptr [ %p0, %loop_pre ], [ %p_next, %add_digit ]\n\
               %acc = phi i64 [ 0, %loop_pre ], [ %acc_next, %add_digit ]\n\
               %ch = load i8, ptr %p\n\
               %done = icmp eq i8 %ch, 0\n\
               br i1 %done, label %digits_done, label %digit_chk\n\
             digit_chk:\n\
               %too_lo = icmp ult i8 %ch, 48\n\
               %too_hi = icmp ugt i8 %ch, 57\n\
               %bad_ch = or i1 %too_lo, %too_hi\n\
               br i1 %bad_ch, label %fail, label %loop_step\n\
             loop_step:\n\
               %d_i8 = sub i8 %ch, 48\n\
               %d_i64 = zext i8 %d_i8 to i64\n\
               %mul_pair = call { i64, i1 } @llvm.umul.with.overflow.i64(i64 %acc, i64 10)\n\
               %mul_v = extractvalue { i64, i1 } %mul_pair, 0\n\
               %mul_ov = extractvalue { i64, i1 } %mul_pair, 1\n\
               br i1 %mul_ov, label %fail, label %add_digit\n\
             add_digit:\n\
               %add_pair = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %mul_v, i64 %d_i64)\n\
               %acc_next = extractvalue { i64, i1 } %add_pair, 0\n\
               %add_ov = extractvalue { i64, i1 } %add_pair, 1\n\
               %p_next = getelementptr inbounds i8, ptr %p, i64 1\n\
               br i1 %add_ov, label %fail, label %loop\n\
             digits_done:\n\
               br i1 %is_signed, label %signed_check, label %unsigned_check\n\
             signed_check:\n\
               br i1 %neg, label %signed_neg, label %signed_pos\n\
             signed_neg:\n\
               %acc_zero = icmp eq i64 %acc, 0\n\
               br i1 %acc_zero, label %fail, label %signed_neg_mag\n\
             signed_neg_mag:\n\
               %mag_too_big = icmp ugt i64 %acc, -9223372036854775808\n\
               br i1 %mag_too_big, label %fail, label %signed_neg_val\n\
             signed_neg_val:\n\
               %neg_val = sub i64 0, %acc\n\
               br label %signed_bounds\n\
             signed_pos:\n\
               %pos_too_big = icmp ugt i64 %acc, 9223372036854775807\n\
               br i1 %pos_too_big, label %fail, label %signed_bounds\n\
             signed_bounds:\n\
               %sval = phi i64 [ %neg_val, %signed_neg_val ], [ %acc, %signed_pos ]\n\
               %s_lo = icmp slt i64 %sval, %min_v\n\
               %s_hi = icmp sgt i64 %sval, %max_v\n\
               %s_bad = or i1 %s_lo, %s_hi\n\
               br i1 %s_bad, label %fail, label %ok_store\n\
             unsigned_check:\n\
               %u_lo = icmp ult i64 %acc, %min_v\n\
               %u_hi = icmp ugt i64 %acc, %max_v\n\
               %u_bad = or i1 %u_lo, %u_hi\n\
               br i1 %u_bad, label %fail, label %ok_store\n\
             ok_store:\n\
               %final_v = phi i64 [ %sval, %signed_bounds ], [ %acc, %unsigned_check ]\n\
               store i64 %final_v, ptr %out\n\
               ret i1 1\n\
             fail:\n\
               ret i1 0\n\
             }\n\n",
        );
    }

    fn emit_json_printers(&mut self, result: &TypeRef) {
        let mut needed = BTreeSet::new();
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

        // Primitive printers.
        let fmt_bool = self.str_gep("{\"bool\":%s}");
        let s_true = self.str_gep("true");
        let s_false = self.str_gep("false");
        let fmt_unit = self.str_gep("\"unit\"");
        let fmt_uint = self.str_gep("{\"int\":{\"ty\":\"%s\",\"value\":\"%llu\"}}");
        let fmt_sint = self.str_gep("{\"int\":{\"ty\":\"%s\",\"value\":\"%lld\"}}");
        let _ = writeln!(
            self.functions_ir,
            "define internal void @verent_print_prim_bool(i1 %v) {{\n\
             entry:\n\
               %s = select i1 %v, ptr {s_true}, ptr {s_false}\n\
               call i32 (ptr, ...) @printf(ptr {fmt_bool}, ptr %s)\n\
               ret void\n\
             }}\n\n\
             define internal void @verent_print_prim_unit(i8 %v) {{\n\
             entry:\n\
               call i32 (ptr, ...) @printf(ptr {fmt_unit})\n\
               ret void\n\
             }}\n\n\
             define internal void @verent_print_prim_u(ptr %ty, i64 %v) {{\n\
             entry:\n\
               call i32 (ptr, ...) @printf(ptr {fmt_uint}, ptr %ty, i64 %v)\n\
               ret void\n\
             }}\n\n\
             define internal void @verent_print_prim_i(ptr %ty, i64 %v) {{\n\
             entry:\n\
               call i32 (ptr, ...) @printf(ptr {fmt_sint}, ptr %ty, i64 %v)\n\
               ret void\n\
             }}\n"
        );

        for td in &self.snapshot.program().types {
            if !needed.contains(&td.id) {
                continue;
            }
            let tid = &td.id;
            let san_tid = sanitize_id(tid);
            let ty_name = format!("%verent.t.{san_tid}");
            let mut pb = FnBuilder::new();
            match &td.l1 {
                None => {
                    self.emit_print_prim(&mut pb, td.repr, "%v");
                    pb.term("ret void");
                }
                Some(L1Type::Record { fields }) => {
                    let hdr =
                        self.str_gep(&format!("{{\"record\":{{\"ty\":\"{tid}\",\"fields\":["));
                    let comma = self.str_gep(",");
                    let f_close = self.str_gep("]");
                    let rec_close = self.str_gep("]}}");
                    pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {hdr})"));
                    for (i, f) in fields.iter().enumerate() {
                        if i > 0 {
                            pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {comma})"));
                        }
                        let f_open = self.str_gep(&format!("[\"{}\",", f.name));
                        pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {f_open})"));
                        let fv = pb.next_reg("fv");
                        pb.emit(&format!("{fv} = extractvalue {ty_name} %v, {i}"));
                        self.emit_print_type_ref(&mut pb, &f.ty, &fv);
                        pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {f_close})"));
                    }
                    pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {rec_close})"));
                    pb.term("ret void");
                }
                Some(L1Type::Array { elem, len }) => {
                    let arr_open = self.str_gep("{\"array\":[");
                    let comma = self.str_gep(",");
                    let arr_close = self.str_gep("]}");
                    let arr_slot = pb.alloca(&ty_name, "parr");
                    let idx_slot = pb.alloca("i64", "pidx");
                    pb.emit(&format!("store {ty_name} %v, ptr {arr_slot}"));
                    pb.emit(&format!("store i64 0, ptr {idx_slot}"));
                    pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {arr_open})"));
                    let hdr = pb.next_lbl("parr_hdr");
                    let body = pb.next_lbl("parr_body");
                    let print_elem = pb.next_lbl("parr_elem");
                    let do_comma = pb.next_lbl("parr_comma");
                    let done = pb.next_lbl("parr_done");
                    pb.term(&format!("br label %{hdr}"));

                    pb.label(&hdr);
                    let cur = pb.next_reg("i");
                    let cond = pb.next_reg("lt");
                    pb.emit(&format!("{cur} = load i64, ptr {idx_slot}"));
                    pb.emit(&format!("{cond} = icmp ult i64 {cur}, {len}"));
                    pb.term(&format!("br i1 {cond}, label %{body}, label %{done}"));

                    pb.label(&body);
                    let gt0 = pb.next_reg("gt0");
                    pb.emit(&format!("{gt0} = icmp ugt i64 {cur}, 0"));
                    pb.term(&format!(
                        "br i1 {gt0}, label %{do_comma}, label %{print_elem}"
                    ));

                    pb.label(&do_comma);
                    pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {comma})"));
                    pb.term(&format!("br label %{print_elem}"));

                    pb.label(&print_elem);
                    let elem_ty = self.llvm_type_ref(elem);
                    let ep = pb.next_reg("ep");
                    let ev = pb.next_reg("ev");
                    pb.emit(&format!(
                        "{ep} = getelementptr inbounds {ty_name}, ptr {arr_slot}, i32 0, i64 {cur}"
                    ));
                    pb.emit(&format!("{ev} = load {elem_ty}, ptr {ep}"));
                    self.emit_print_type_ref(&mut pb, elem, &ev);
                    let nxt = pb.next_reg("inxt");
                    pb.emit(&format!("{nxt} = add i64 {cur}, 1"));
                    pb.emit(&format!("store i64 {nxt}, ptr {idx_slot}"));
                    pb.term(&format!("br label %{hdr}"));

                    pb.label(&done);
                    pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {arr_close})"));
                    pb.term("ret void");
                }
                Some(L1Type::Enum { variants }) => {
                    let tag = pb.next_reg("tag");
                    pb.emit(&format!("{tag} = extractvalue {ty_name} %v, 0"));
                    let def_lbl = pb.next_lbl("penum_def");
                    let mut cases = Vec::with_capacity(variants.len());
                    let mut arm_lbls = Vec::with_capacity(variants.len());
                    for v in variants {
                        let (tag_idx, _) = self.enum_layouts[tid.as_str()].variants[&v.name];
                        let lbl = pb.next_lbl(&format!("penum_{tag_idx}"));
                        cases.push(format!("i32 {tag_idx}, label %{lbl}"));
                        arm_lbls.push(lbl);
                    }
                    pb.term(&format!(
                        "switch i32 {tag}, label %{def_lbl} [ {} ]",
                        cases.join(" ")
                    ));
                    let s_null = self.str_gep("null");
                    let s_close = self.str_gep("}}");
                    for (v, lbl) in variants.iter().zip(arm_lbls) {
                        pb.label(&lbl);
                        let hdr = self.str_gep(&format!(
                            "{{\"variant\":{{\"ty\":\"{tid}\",\"variant\":\"{}\",\"payload\":",
                            v.name
                        ));
                        pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {hdr})"));
                        if let Some(pt) = &v.payload {
                            let (_, Some(slot_idx)) =
                                self.enum_layouts[tid.as_str()].variants[&v.name]
                            else {
                                unreachable!("payload slot")
                            };
                            let pv = pb.next_reg("pv");
                            pb.emit(&format!("{pv} = extractvalue {ty_name} %v, {slot_idx}"));
                            self.emit_print_type_ref(&mut pb, pt, &pv);
                        } else {
                            pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {s_null})"));
                        }
                        pb.emit(&format!("call i32 (ptr, ...) @printf(ptr {s_close})"));
                        pb.term("ret void");
                    }
                    pb.label(&def_lbl);
                    pb.term("ret void");
                }
            }
            self.functions_ir.push_str(&pb.finish(&format!(
                "define internal void @verent_print_t_{san_tid}({ty_name} %v)"
            )));
        }

        let res_ty = self.llvm_type_ref(result);
        let mut rpb = FnBuilder::new();
        self.emit_print_type_ref(&mut rpb, result, "%v");
        rpb.term("ret void");
        self.functions_ir.push_str(&rpb.finish(&format!(
            "define internal void @verent_print_result({res_ty} %v)"
        )));
    }

    fn emit_print_type_ref(&mut self, b: &mut FnBuilder, ty: &TypeRef, reg: &str) {
        match ty {
            TypeRef::Primitive(p) => self.emit_print_prim(b, *p, reg),
            TypeRef::Named(tid) => {
                let san_tid = sanitize_id(tid);
                let nty = format!("%verent.t.{san_tid}");
                b.emit(&format!("call void @verent_print_t_{san_tid}({nty} {reg})"));
            }
        }
    }

    fn emit_print_prim(&mut self, b: &mut FnBuilder, prim: Primitive, reg: &str) {
        match prim {
            Primitive::Bool => b.emit(&format!("call void @verent_print_prim_bool(i1 {reg})")),
            Primitive::Unit => b.emit(&format!("call void @verent_print_prim_unit(i8 {reg})")),
            Primitive::U8 | Primitive::U16 | Primitive::U32 | Primitive::U64 => {
                let tag = self.str_gep(prim_suffix(prim));
                let val64 = if prim_bits(prim) < 64 {
                    let z = b.next_reg("u64");
                    b.emit(&format!("{z} = zext {} {reg} to i64", llvm_prim(prim)));
                    z
                } else {
                    reg.to_owned()
                };
                b.emit(&format!(
                    "call void @verent_print_prim_u(ptr {tag}, i64 {val64})"
                ));
            }
            Primitive::I8 | Primitive::I16 | Primitive::I32 | Primitive::I64 => {
                let tag = self.str_gep(prim_suffix(prim));
                let val64 = if prim_bits(prim) < 64 {
                    let s = b.next_reg("i64");
                    b.emit(&format!("{s} = sext {} {reg} to i64", llvm_prim(prim)));
                    s
                } else {
                    reg.to_owned()
                };
                b.emit(&format!(
                    "call void @verent_print_prim_i(ptr {tag}, i64 {val64})"
                ));
            }
        }
    }

    fn resolve_primitive(&self, ty: &TypeRef) -> Primitive {
        match ty {
            TypeRef::Primitive(p) => *p,
            TypeRef::Named(id) => self.types_by_id[id.as_str()].repr,
        }
    }

    fn val_type_to_prim(&self, ty: &LlvmValType) -> Primitive {
        match ty {
            LlvmValType::Prim(p) => *p,
            LlvmValType::Named(id) => self.types_by_id[id.as_str()].repr,
            LlvmValType::ArrayLit { .. } => unreachable!("primitive expected"),
        }
    }

    fn llvm_type_ref(&self, ty: &TypeRef) -> String {
        match ty {
            TypeRef::Primitive(p) => llvm_prim(*p).into(),
            TypeRef::Named(id) => format!("%verent.t.{}", sanitize_id(id)),
        }
    }

    fn llvm_val_type(&self, ty: &LlvmValType) -> String {
        match ty {
            LlvmValType::Prim(p) => llvm_prim(*p).into(),
            LlvmValType::Named(id) => format!("%verent.t.{}", sanitize_id(id)),
            LlvmValType::ArrayLit { elem, len } => {
                format!("[{len} x {}]", self.llvm_type_ref(elem))
            }
        }
    }

    fn unify_types(&self, a: &LlvmValType, b: &LlvmValType) -> LlvmValType {
        match (a, b) {
            (LlvmValType::Named(id), LlvmValType::ArrayLit { .. })
            | (LlvmValType::ArrayLit { .. }, LlvmValType::Named(id)) => {
                LlvmValType::Named(id.clone())
            }
            _ => a.clone(),
        }
    }

    fn infer_expr_type(
        &self,
        expr: &Expr,
        locals: &BTreeMap<String, (String, LlvmValType)>,
        expected: Option<&TypeRef>,
    ) -> LlvmValType {
        match expr {
            Expr::Read(id) => locals[id].1.clone(),
            Expr::Int { ty, .. } => LlvmValType::Prim(*ty),
            Expr::Bool(_) => LlvmValType::Prim(Primitive::Bool),
            Expr::Unit => LlvmValType::Prim(Primitive::Unit),
            Expr::Widen { ty, .. } | Expr::Convert { ty, .. } => LlvmValType::Prim(*ty),
            Expr::Call { function, .. } => {
                LlvmValType::from_type_ref(&self.funcs_by_id[function.as_str()].result)
            }
            Expr::Binary { op, left, right } => match op {
                Op::Eq | Op::Lt | Op::And | Op::Or => LlvmValType::Prim(Primitive::Bool),
                Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let lt = self.infer_expr_type(left, locals, expected);
                    let rt = self.infer_expr_type(right, locals, expected);
                    self.unify_types(&lt, &rt)
                }
            },
            Expr::If {
                then_branch,
                else_branch,
                ..
            } => {
                if let Some(exp) = expected {
                    LlvmValType::from_type_ref(exp)
                } else {
                    let tt = self.infer_expr_type(then_branch, locals, None);
                    let et = self.infer_expr_type(else_branch, locals, None);
                    self.unify_types(&tt, &et)
                }
            }
            Expr::ArrayLit { elem_ty, items } => LlvmValType::ArrayLit {
                elem: elem_ty.clone(),
                len: items.len(),
            },
            Expr::Index { array, .. } => match self.infer_expr_type(array, locals, None) {
                LlvmValType::Named(tid) => match &self.types_by_id[tid.as_str()].l1 {
                    Some(L1Type::Array { elem, .. }) => LlvmValType::from_type_ref(elem),
                    _ => unreachable!("validated array"),
                },
                LlvmValType::ArrayLit { elem, .. } => LlvmValType::from_type_ref(&elem),
                LlvmValType::Prim(_) => unreachable!("validated array"),
            },
            Expr::RecordLit { ty, .. } | Expr::Variant { ty, .. } => LlvmValType::Named(ty.clone()),
            Expr::Field { record, field } => {
                let LlvmValType::Named(tid) = self.infer_expr_type(record, locals, None) else {
                    unreachable!("validated record")
                };
                let Some(L1Type::Record { fields }) = &self.types_by_id[tid.as_str()].l1 else {
                    unreachable!("validated record")
                };
                let f = fields.iter().find(|f| f.name == *field).expect("field");
                LlvmValType::from_type_ref(&f.ty)
            }
            Expr::Match { scrutinee, arms } => {
                if let Some(exp) = expected {
                    LlvmValType::from_type_ref(exp)
                } else {
                    let LlvmValType::Named(enum_id) = self.infer_expr_type(scrutinee, locals, None)
                    else {
                        unreachable!("validated enum")
                    };
                    let Some(L1Type::Enum { variants }) = &self.types_by_id[enum_id.as_str()].l1
                    else {
                        unreachable!("validated enum")
                    };
                    let mut cur: Option<LlvmValType> = None;
                    for arm in arms {
                        let mut arm_locals = locals.clone();
                        if let Some(b) = &arm.binding {
                            let v = variants
                                .iter()
                                .find(|v| v.name == arm.variant)
                                .expect("var");
                            let pt = v.payload.as_ref().expect("payload");
                            arm_locals.insert(
                                b.id.clone(),
                                (String::new(), LlvmValType::from_type_ref(pt)),
                            );
                        }
                        let bt = self.infer_expr_type(&arm.body, &arm_locals, None);
                        cur = Some(match cur {
                            None => bt,
                            Some(prev) => self.unify_types(&prev, &bt),
                        });
                    }
                    cur.expect("non-empty arms")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{execute, import_source, Value};
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "verent_llvm_test_{}_{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("create scratch dir");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn verify_llvm_as(ir: &str) {
        let scratch = Scratch::new();
        let ll_path = scratch.0.join("module.ll");
        let bc_path = scratch.0.join("module.bc");
        fs::write(&ll_path, ir).expect("write ir");
        let out = Command::new("llvm-as")
            .arg(&ll_path)
            .arg("-o")
            .arg(&bc_path)
            .output()
            .expect("run llvm-as");
        assert!(
            out.status.success(),
            "llvm-as failed:\n{}\n---IR---\n{ir}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn emitted_llvm_ir_validates_with_llvm_as_and_runs_differential_harness() {
        let adc_src = include_str!("../examples/adc_verified.vrn");
        let adc_man = include_bytes!("../examples/adc_verified.manifest.json");
        let adc = import_source(adc_src, Some(adc_man)).unwrap();

        let standalone = emit_llvm(&adc).expect("emit_llvm");
        assert!(standalone.contains("; Generated by Verent LLVM IR backend"));
        assert!(standalone.contains("wcet"));
        assert!(standalone.contains("stack_budget"));
        assert!(standalone.contains("mmio_memory_ordering"));
        assert!(standalone.contains("dma_aliasing"));
        assert!(standalone.contains("interrupt_latency"));
        assert!(!standalone.contains("@main("));
        verify_llvm_as(&standalone);

        let fn_id = adc.resolve("metrology", "adc_to_mv").unwrap();
        let harness = emit_llvm_harness(&adc, fn_id).expect("emit_llvm_harness");
        verify_llvm_as(&harness);

        let scratch = Scratch::new();
        let ll_path = scratch.0.join("adc.ll");
        let exe_path = scratch.0.join("adc_bin");
        fs::write(&ll_path, &harness).expect("write harness");
        let cc = Command::new("clang")
            .args(["-O1", "-Wno-override-module"])
            .arg(&ll_path)
            .arg("-o")
            .arg(&exe_path)
            .output()
            .expect("run clang");
        assert!(
            cc.status.success(),
            "clang failed: {}",
            String::from_utf8_lossy(&cc.stderr)
        );

        for sample in [0i128, 2048, 4095, 4096] {
            let out = Command::new(&exe_path)
                .arg(sample.to_string())
                .output()
                .expect("run harness");
            let interp = execute(
                &adc,
                fn_id,
                &[Value::Int {
                    ty: Primitive::U16,
                    value: sample,
                }],
                100_000,
            );
            match interp {
                Ok(exec) => {
                    assert!(out.status.success());
                    let parsed: serde_json::Value =
                        serde_json::from_slice(&out.stdout).expect("stdout json");
                    assert_eq!(parsed["value"], serde_json::to_value(&exec.value).unwrap());
                }
                Err(fault) => {
                    assert!(!out.status.success());
                    let parsed: serde_json::Value =
                        serde_json::from_slice(&out.stderr).expect("stderr json");
                    assert_eq!(parsed["code"], fault.code);
                }
            }
        }
    }

    #[test]
    fn emitted_llvm_ir_supports_l1_constructs_and_signed_edge_cases() {
        let w3 = import_source(
            include_str!("../examples/w3_packet.vrn"),
            Some(include_bytes!("../examples/w3_packet.manifest.json")),
        )
        .unwrap();
        let w4 = import_source(
            include_str!("../examples/w4_window.vrn"),
            Some(include_bytes!("../examples/w4_window.manifest.json")),
        )
        .unwrap();
        let w5 = import_source(
            include_str!("../examples/w5_energy.vrn"),
            Some(include_bytes!("../examples/w5_energy.manifest.json")),
        )
        .unwrap();
        let w6 = import_source(
            include_str!("../examples/w6_fw_update.vrn"),
            Some(include_bytes!("../examples/w6_fw_update.manifest.json")),
        )
        .unwrap();

        for snap in [&w3, &w4, &w5, &w6] {
            let ir = emit_llvm(snap).expect("emit_llvm");
            verify_llvm_as(&ir);
        }

        // L1 composite parameter in harness returns unsupported; L1 return value compiles and prints JSON.
        let unwrap_err = emit_llvm_harness(&w3, "packet.unwrap_length").unwrap_err();
        assert_eq!(unwrap_err.code, "unsupported");
        let missing_err = emit_llvm_harness(&w3, "packet.nope").unwrap_err();
        assert_eq!(missing_err.code, "unknown_reference");

        let w3_harness = emit_llvm_harness(&w3, "packet.validate_header").unwrap();
        let w4_harness = emit_llvm_harness(&w4, "window.window_sum").unwrap();
        let edge_snap = import_source(
            "module m;\n\
             fn div_i64(a: i64, b: i64) -> i64 { return a / b; }\n\
             fn conv_u8(x: i16) -> u8 { return convert<u8>(x); }\n\
             fn loop_span(s: i16, e: i16) -> i16 {\n\
                 for i: i16 in s..e acc sum: i16 = 0i16 invariant sum >= 0i16 { sum + 1i16 }\n\
                 return sum;\n\
             }\n",
            None,
        )
        .unwrap();
        let div_harness = emit_llvm_harness(&edge_snap, "m.div_i64").unwrap();
        let conv_harness = emit_llvm_harness(&edge_snap, "m.conv_u8").unwrap();
        let loop_harness = emit_llvm_harness(&edge_snap, "m.loop_span").unwrap();

        let scratch = Scratch::new();
        for (tag, ir, cases) in [
            (
                "w3",
                w3_harness,
                vec![vec!["4242", "1", "64"], vec!["1234", "1", "64"]],
            ),
            ("w4", w4_harness, vec![vec!["10", "20", "30", "40"]]),
            (
                "div",
                div_harness,
                vec![
                    vec!["-9223372036854775808", "-1"],
                    vec!["10", "0"],
                    vec!["-9223372036854775808", "2"],
                ],
            ),
            (
                "conv",
                conv_harness,
                vec![vec!["-1"], vec!["256"], vec!["42"]],
            ),
            (
                "loop",
                loop_harness,
                vec![vec!["5", "2"], vec!["-500", "600"], vec!["0", "5"]],
            ),
        ] {
            verify_llvm_as(&ir);
            let ll = scratch.0.join(format!("{tag}.ll"));
            let exe = scratch.0.join(tag);
            fs::write(&ll, &ir).unwrap();
            let cc = Command::new("clang")
                .args(["-O1", "-Wno-override-module"])
                .arg(&ll)
                .arg("-o")
                .arg(&exe)
                .output()
                .unwrap();
            assert!(
                cc.status.success(),
                "{tag} clang failed: {}",
                String::from_utf8_lossy(&cc.stderr)
            );
            let fn_id = match tag {
                "w3" => w3.resolve("packet", "validate_header").unwrap(),
                "w4" => w4.resolve("window", "window_sum").unwrap(),
                "div" => edge_snap.resolve("m", "div_i64").unwrap(),
                "conv" => edge_snap.resolve("m", "conv_u8").unwrap(),
                _ => edge_snap.resolve("m", "loop_span").unwrap(),
            };
            let snap = match tag {
                "w3" => &w3,
                "w4" => &w4,
                _ => &edge_snap,
            };
            let func = snap
                .program()
                .functions
                .iter()
                .find(|f| f.id == fn_id)
                .unwrap();
            for args_str in cases {
                let out = Command::new(&exe).args(&args_str).output().unwrap();
                let vals: Vec<Value> = func
                    .params
                    .iter()
                    .zip(&args_str)
                    .map(|(p, s)| {
                        let prim = match &p.ty {
                            TypeRef::Primitive(pr) => *pr,
                            TypeRef::Named(tid) => {
                                snap.program()
                                    .types
                                    .iter()
                                    .find(|t| t.id == *tid)
                                    .unwrap()
                                    .repr
                            }
                        };
                        Value::Int {
                            ty: prim,
                            value: s.parse::<i128>().unwrap(),
                        }
                    })
                    .collect();
                match execute(snap, fn_id, &vals, 100_000) {
                    Ok(exec) => {
                        assert!(
                            out.status.success(),
                            "{tag} {args_str:?} faulted: {}",
                            String::from_utf8_lossy(&out.stderr)
                        );
                        let parsed: serde_json::Value =
                            serde_json::from_slice(&out.stdout).unwrap();
                        assert_eq!(parsed["value"], serde_json::to_value(&exec.value).unwrap());
                    }
                    Err(fault) => {
                        assert!(!out.status.success(), "{tag} {args_str:?} did not fault");
                        let parsed: serde_json::Value =
                            serde_json::from_slice(&out.stderr).unwrap();
                        assert_eq!(parsed["code"], fault.code);
                    }
                }
            }
        }
    }
}
