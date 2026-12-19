use crate::model::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Default)]
pub(crate) struct Indexes {
    pub(crate) names: BTreeMap<String, BTreeMap<String, String>>,
    pub(crate) forward: BTreeMap<String, Vec<Edge>>,
    pub(crate) reverse: BTreeMap<String, Vec<Edge>>,
}

#[derive(Clone, Copy)]
enum Entity<'a> {
    Module,
    Type(&'a TypeDef),
    Function(&'a Function),
    Binding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValueType<'a> {
    Prim(Primitive),
    L1(&'a str),
}

impl<'a> ValueType<'a> {
    fn is_bool(self) -> bool {
        matches!(self, Self::Prim(Primitive::Bool))
    }

    fn as_primitive(self) -> Option<Primitive> {
        match self {
            Self::Prim(p) => Some(p),
            Self::L1(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExprType<'a> {
    Exact(ValueType<'a>),
    ArrayLit { elem: ValueType<'a>, len: usize },
}

struct Signature<'a> {
    params: Vec<ValueType<'a>>,
    result: ValueType<'a>,
}

struct Checker<'a> {
    program: &'a Program,
    entities: BTreeMap<&'a str, Entity<'a>>,
    imports: BTreeMap<&'a str, BTreeSet<&'a str>>,
    signatures: BTreeMap<&'a str, Signature<'a>>,
    edges: BTreeSet<Edge>,
    names: BTreeMap<String, BTreeMap<String, String>>,
}

pub(crate) fn function_expected_schema(function: &Function, l1_types: &BTreeSet<&str>) -> u32 {
    if function.expected_schema() == 4 {
        return 4;
    }
    let uses_l1_ref = |ty: &TypeRef| match ty {
        TypeRef::Primitive(_) => false,
        TypeRef::Named(id) => l1_types.contains(id.as_str()),
    };
    if function.params.iter().any(|p| uses_l1_ref(&p.ty))
        || uses_l1_ref(&function.result)
        || function.body.iter().any(|stmt| match stmt {
            Stmt::Let { binding, .. } => uses_l1_ref(&binding.ty),
            Stmt::ForRange { .. } => true,
            Stmt::Return(_) => false,
        })
    {
        return 4;
    }
    function.expected_schema()
}

pub(crate) fn validate(program: &Program) -> Result<Indexes, Diagnostic> {
    let mut checker = Checker {
        program,
        entities: BTreeMap::new(),
        imports: BTreeMap::new(),
        signatures: BTreeMap::new(),
        edges: BTreeSet::new(),
        names: BTreeMap::new(),
    };
    let l1_types: BTreeSet<&str> = program
        .types
        .iter()
        .filter(|ty| ty.l1.is_some())
        .map(|ty| ty.id.as_str())
        .collect();
    let schema = program
        .types
        .iter()
        .map(TypeDef::expected_schema)
        .chain(
            program
                .functions
                .iter()
                .map(|f| function_expected_schema(f, &l1_types)),
        )
        .max()
        .unwrap_or(1);
    check_schema(program.schema, schema, "/schema", None)?;
    checker.register_entities(&l1_types)?;
    checker.check_imports()?;
    checker.check_members()?;
    checker.check_l1_types()?;
    checker.check_signatures()?;
    checker.check_bodies()?;
    checker.check_call_graph()?;
    Ok(checker.into_indexes())
}

fn check_schema(
    schema: u32,
    expected: u32,
    path: &str,
    entity: Option<&str>,
) -> Result<(), Diagnostic> {
    if schema == expected {
        Ok(())
    } else {
        Err(Diagnostic::new(
            "schema",
            path,
            format!("schema {schema} does not match required schema {expected}"),
            entity,
        ))
    }
}

pub(crate) fn valid_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 64
        && matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

impl<'a> Checker<'a> {
    fn register(
        &mut self,
        id: &'a str,
        name: &str,
        kind: Entity<'a>,
        path: &str,
    ) -> Result<(), Diagnostic> {
        if !valid_identifier(id) {
            return Err(Diagnostic::new(
                "invalid_id",
                &format!("{path}/id"),
                "ID must match the version 1 identifier syntax",
                Some(id),
            ));
        }
        if !valid_identifier(name) {
            return Err(Diagnostic::new(
                "invalid_name",
                &format!("{path}/name"),
                "name must match the version 1 identifier syntax",
                Some(id),
            ));
        }
        if self.entities.insert(id, kind).is_some() {
            return Err(Diagnostic::new(
                "duplicate_id",
                &format!("{path}/id"),
                format!("duplicate logical ID {id}"),
                Some(id),
            ));
        }
        Ok(())
    }

    fn register_entities(&mut self, l1_types: &BTreeSet<&str>) -> Result<(), Diagnostic> {
        for (i, module) in self.program.modules.iter().enumerate() {
            let path = format!("/modules/{i}");
            check_schema(
                module.schema,
                1,
                &format!("{path}/schema"),
                Some(&module.id),
            )?;
            self.register(&module.id, &module.name, Entity::Module, &path)?;
            if self
                .names
                .insert(module.name.clone(), BTreeMap::new())
                .is_some()
            {
                return Err(duplicate_name(&module.name, &path, &module.id));
            }
        }
        for (i, ty) in self.program.types.iter().enumerate() {
            let path = format!("/types/{i}");
            check_schema(
                ty.schema,
                ty.expected_schema(),
                &format!("{path}/schema"),
                Some(&ty.id),
            )?;
            if ty.l1.is_some() && (ty.repr != Primitive::Unit || ty.bounds.is_some()) {
                return Err(Diagnostic::new(
                    "invalid_type",
                    &format!("{path}/l1"),
                    "L1 type definitions require repr unit and bounds none",
                    Some(&ty.id),
                ));
            }
            if let Some(bounds) = &ty.bounds {
                if !valid_literal(ty.repr, &bounds.min)
                    || !valid_literal(ty.repr, &bounds.max)
                    || bounds.min.parse::<i128>().expect("valid bound")
                        > bounds.max.parse::<i128>().expect("valid bound")
                {
                    return Err(Diagnostic::new("invalid_literal", &format!("{path}/bounds"),
                        "refinement must be a nonempty inclusive interval of canonical integers in the representation",
                        Some(&ty.id)));
                }
            }
            self.register(&ty.id, &ty.name, Entity::Type(ty), &path)?;
        }
        for (i, function) in self.program.functions.iter().enumerate() {
            let path = format!("/functions/{i}");
            check_schema(
                function.schema,
                function_expected_schema(function, l1_types),
                &format!("{path}/schema"),
                Some(&function.id),
            )?;
            self.register(
                &function.id,
                &function.name,
                Entity::Function(function),
                &path,
            )?;
            for (p, binding) in function.params.iter().enumerate() {
                self.register(
                    &binding.id,
                    &binding.name,
                    Entity::Binding,
                    &format!("{path}/params/{p}"),
                )?;
            }
            for (s, stmt) in function.body.iter().enumerate() {
                let stmt_path = format!("{path}/body/{s}");
                match stmt {
                    Stmt::Let { binding, value } => {
                        self.register(
                            &binding.id,
                            &binding.name,
                            Entity::Binding,
                            &format!("{stmt_path}/let/binding"),
                        )?;
                        self.register_expr_bindings(value, &format!("{stmt_path}/let/value"))?;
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
                        self.register(
                            &index.id,
                            &index.name,
                            Entity::Binding,
                            &format!("{stmt_path}/for_range/index"),
                        )?;
                        self.register(
                            &acc.id,
                            &acc.name,
                            Entity::Binding,
                            &format!("{stmt_path}/for_range/acc"),
                        )?;
                        self.register_expr_bindings(
                            start,
                            &format!("{stmt_path}/for_range/start"),
                        )?;
                        self.register_expr_bindings(end, &format!("{stmt_path}/for_range/end"))?;
                        self.register_expr_bindings(init, &format!("{stmt_path}/for_range/init"))?;
                        self.register_expr_bindings(step, &format!("{stmt_path}/for_range/step"))?;
                    }
                    Stmt::Return(expr) => {
                        self.register_expr_bindings(expr, &format!("{stmt_path}/return"))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn register_expr_bindings(
        &mut self,
        root: &'a Expr,
        root_path: &str,
    ) -> Result<(), Diagnostic> {
        let mut stack = vec![(root, root_path.to_string())];
        while let Some((expr, path)) = stack.pop() {
            match expr {
                Expr::Read(_) | Expr::Int { .. } | Expr::Bool(_) | Expr::Unit => {}
                Expr::Binary { left, right, .. } => {
                    stack.push((right, format!("{path}/binary/right")));
                    stack.push((left, format!("{path}/binary/left")));
                }
                Expr::Call { args, .. } => {
                    for (a, arg) in args.iter().enumerate().rev() {
                        stack.push((arg, format!("{path}/call/args/{a}")));
                    }
                }
                Expr::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    stack.push((else_branch, format!("{path}/if/else_branch")));
                    stack.push((then_branch, format!("{path}/if/then_branch")));
                    stack.push((condition, format!("{path}/if/condition")));
                }
                Expr::Widen { value, .. } => {
                    stack.push((value, format!("{path}/widen/value")));
                }
                Expr::Convert { value, .. } => {
                    stack.push((value, format!("{path}/convert/value")));
                }
                Expr::ArrayLit { items, .. } => {
                    for (idx, item) in items.iter().enumerate().rev() {
                        stack.push((item, format!("{path}/array_lit/items/{idx}")));
                    }
                }
                Expr::Index { array, index } => {
                    stack.push((index, format!("{path}/index/index")));
                    stack.push((array, format!("{path}/index/array")));
                }
                Expr::RecordLit { fields, .. } => {
                    for (f, field) in fields.iter().enumerate().rev() {
                        stack.push((&field.value, format!("{path}/record_lit/fields/{f}/value")));
                    }
                }
                Expr::Field { record, .. } => {
                    stack.push((record, format!("{path}/field/record")));
                }
                Expr::Variant {
                    payload: Some(payload),
                    ..
                } => {
                    stack.push((payload, format!("{path}/variant/payload")));
                }
                Expr::Variant { payload: None, .. } => {}
                Expr::Match { scrutinee, arms } => {
                    for (a, arm) in arms.iter().enumerate().rev() {
                        if let Some(binding) = &arm.binding {
                            self.register(
                                &binding.id,
                                &binding.name,
                                Entity::Binding,
                                &format!("{path}/match/arms/{a}/binding"),
                            )?;
                        }
                        stack.push((&arm.body, format!("{path}/match/arms/{a}/body")));
                    }
                    stack.push((scrutinee, format!("{path}/match/scrutinee")));
                }
            }
        }
        Ok(())
    }

    fn entity(&self, id: &str, path: &str, owner: &str) -> Result<Entity<'a>, Diagnostic> {
        self.entities.get(id).copied().ok_or_else(|| {
            Diagnostic::new(
                "unknown_reference",
                path,
                format!("unknown logical ID {id}"),
                Some(owner),
            )
        })
    }

    fn require_module(&self, id: &str, path: &str, owner: &str) -> Result<(), Diagnostic> {
        if matches!(self.entity(id, path, owner)?, Entity::Module) {
            Ok(())
        } else {
            Err(wrong_kind(id, "module", path, owner))
        }
    }

    fn edge(&mut self, source: &str, target: &str, kind: EdgeKind) {
        self.edges.insert(Edge {
            source: source.into(),
            target: target.into(),
            kind,
        });
    }

    fn check_imports(&mut self) -> Result<(), Diagnostic> {
        for (i, module) in self.program.modules.iter().enumerate() {
            let mut imports = BTreeSet::new();
            for (m, imported) in module.imports.iter().enumerate() {
                let path = format!("/modules/{i}/imports/{m}");
                self.require_module(imported, &path, &module.id)?;
                if imported == &module.id || !imports.insert(imported.as_str()) {
                    return Err(Diagnostic::new(
                        "invalid_import",
                        &path,
                        "self imports and duplicate imports are forbidden",
                        Some(&module.id),
                    ));
                }
                self.edge(&module.id, imported, EdgeKind::Import);
            }
            self.imports.insert(&module.id, imports);
        }
        Ok(())
    }

    fn check_members(&mut self) -> Result<(), Diagnostic> {
        let module_names: BTreeMap<_, _> = self
            .program
            .modules
            .iter()
            .map(|module| (module.id.as_str(), module.name.as_str()))
            .collect();
        for (i, ty) in self.program.types.iter().enumerate() {
            self.add_member(
                &module_names,
                &ty.id,
                &ty.name,
                &ty.module,
                &format!("/types/{i}"),
            )?;
        }
        for (i, function) in self.program.functions.iter().enumerate() {
            self.add_member(
                &module_names,
                &function.id,
                &function.name,
                &function.module,
                &format!("/functions/{i}"),
            )?;
        }
        Ok(())
    }

    fn add_member(
        &mut self,
        module_names: &BTreeMap<&str, &str>,
        id: &str,
        name: &str,
        module: &str,
        path: &str,
    ) -> Result<(), Diagnostic> {
        self.require_module(module, &format!("{path}/module"), id)?;
        let module_name = module_names[module];
        let names = self
            .names
            .get_mut(module_name)
            .expect("registered module name");
        if names.insert(name.into(), id.into()).is_some() {
            return Err(duplicate_name(name, path, id));
        }
        self.edge(id, module, EdgeKind::Membership);
        Ok(())
    }

    fn check_access(
        &self,
        owner_id: &str,
        owner_module: &str,
        target_module: &str,
        path: &str,
    ) -> Result<(), Diagnostic> {
        if owner_module == target_module || self.imports[owner_module].contains(target_module) {
            Ok(())
        } else {
            Err(Diagnostic::new(
                "inaccessible_reference",
                path,
                format!("module {target_module} is not directly imported"),
                Some(owner_id),
            ))
        }
    }

    fn resolve_type_for(
        &mut self,
        ty: &TypeRef,
        owner_id: &str,
        owner_module: &str,
        path: &str,
    ) -> Result<ValueType<'a>, Diagnostic> {
        match ty {
            TypeRef::Primitive(primitive) => Ok(ValueType::Prim(*primitive)),
            TypeRef::Named(id) => {
                let path = format!("{path}/named");
                let Entity::Type(target) = self.entity(id, &path, owner_id)? else {
                    return Err(wrong_kind(id, "type", &path, owner_id));
                };
                self.check_access(owner_id, owner_module, &target.module, &path)?;
                self.edge(owner_id, id, EdgeKind::TypeUse);
                if target.l1.is_some() {
                    Ok(ValueType::L1(&target.id))
                } else {
                    Ok(ValueType::Prim(target.repr))
                }
            }
        }
    }

    fn resolve_type(
        &mut self,
        ty: &TypeRef,
        function: &Function,
        path: &str,
    ) -> Result<ValueType<'a>, Diagnostic> {
        self.resolve_type_for(ty, &function.id, &function.module, path)
    }

    fn l1_def(&self, id: &str) -> &'a L1Type {
        match self.entities.get(id) {
            Some(Entity::Type(ty)) => ty.l1.as_ref().expect("L1 type definition"),
            _ => unreachable!("validated L1 type"),
        }
    }

    fn type_ref_value_type(&self, ty: &TypeRef) -> ValueType<'a> {
        match ty {
            TypeRef::Primitive(p) => ValueType::Prim(*p),
            TypeRef::Named(id) => match self.entities.get(id.as_str()) {
                Some(Entity::Type(target)) if target.l1.is_some() => ValueType::L1(&target.id),
                Some(Entity::Type(target)) => ValueType::Prim(target.repr),
                _ => unreachable!("validated type ref"),
            },
        }
    }

    fn check_l1_types(&mut self) -> Result<(), Diagnostic> {
        let mut degrees: BTreeMap<&'a str, usize> = self
            .program
            .types
            .iter()
            .filter(|ty| ty.l1.is_some())
            .map(|ty| (ty.id.as_str(), 0))
            .collect();
        let mut successors: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
        for (i, ty) in self.program.types.iter().enumerate() {
            let Some(l1) = &ty.l1 else {
                continue;
            };
            let path = format!("/types/{i}/l1");
            match l1 {
                L1Type::Record { fields } => {
                    if fields.is_empty() {
                        return Err(Diagnostic::new(
                            "invalid_type",
                            &format!("{path}/record/fields"),
                            "record type must define at least one field",
                            Some(&ty.id),
                        ));
                    }
                    let mut names = BTreeSet::new();
                    for (f, field) in fields.iter().enumerate() {
                        let fpath = format!("{path}/record/fields/{f}");
                        if !valid_identifier(&field.name) {
                            return Err(Diagnostic::new(
                                "invalid_name",
                                &format!("{fpath}/name"),
                                "field name must match version 1 identifier syntax",
                                Some(&ty.id),
                            ));
                        }
                        if !names.insert(field.name.as_str()) {
                            return Err(duplicate_name(&field.name, &fpath, &ty.id));
                        }
                        let resolved = self.resolve_type_for(
                            &field.ty,
                            &ty.id,
                            &ty.module,
                            &format!("{fpath}/ty"),
                        )?;
                        if let ValueType::L1(target) = resolved {
                            *degrees.get_mut(target).expect("L1 type") += 1;
                            successors.entry(&ty.id).or_default().push(target);
                        }
                    }
                }
                L1Type::Array { elem, len } => {
                    if !(1..=MAX_ARRAY_LEN).contains(len) {
                        return Err(Diagnostic::new(
                            "invalid_type",
                            &format!("{path}/array/len"),
                            format!("array length must be in 1..={MAX_ARRAY_LEN}"),
                            Some(&ty.id),
                        ));
                    }
                    let resolved = self.resolve_type_for(
                        elem,
                        &ty.id,
                        &ty.module,
                        &format!("{path}/array/elem"),
                    )?;
                    if let ValueType::L1(target) = resolved {
                        *degrees.get_mut(target).expect("L1 type") += 1;
                        successors.entry(&ty.id).or_default().push(target);
                    }
                }
                L1Type::Enum { variants } => {
                    if variants.is_empty() {
                        return Err(Diagnostic::new(
                            "invalid_type",
                            &format!("{path}/enum/variants"),
                            "enum type must define at least one variant",
                            Some(&ty.id),
                        ));
                    }
                    let mut names = BTreeSet::new();
                    for (v, variant) in variants.iter().enumerate() {
                        let vpath = format!("{path}/enum/variants/{v}");
                        if !valid_identifier(&variant.name) {
                            return Err(Diagnostic::new(
                                "invalid_name",
                                &format!("{vpath}/name"),
                                "variant name must match version 1 identifier syntax",
                                Some(&ty.id),
                            ));
                        }
                        if !names.insert(variant.name.as_str()) {
                            return Err(duplicate_name(&variant.name, &vpath, &ty.id));
                        }
                        if let Some(payload) = &variant.payload {
                            let resolved = self.resolve_type_for(
                                payload,
                                &ty.id,
                                &ty.module,
                                &format!("{vpath}/payload"),
                            )?;
                            if let ValueType::L1(target) = resolved {
                                *degrees.get_mut(target).expect("L1 type") += 1;
                                successors.entry(&ty.id).or_default().push(target);
                            }
                        }
                    }
                }
            }
        }
        let mut ready: VecDeque<_> = degrees
            .iter()
            .filter_map(|(&id, &degree)| (degree == 0).then_some(id))
            .collect();
        while let Some(id) = ready.pop_front() {
            if let Some(targets) = successors.get(id) {
                for target in targets {
                    let degree = degrees.get_mut(target).expect("L1 type");
                    *degree -= 1;
                    if *degree == 0 {
                        ready.push_back(target);
                    }
                }
            }
        }
        if degrees.values().any(|&degree| degree > 0) {
            return Err(Diagnostic::new(
                "recursive_type",
                "/types",
                "L1 type definitions must be acyclic",
                None,
            ));
        }
        Ok(())
    }

    fn check_signatures(&mut self) -> Result<(), Diagnostic> {
        for (i, function) in self.program.functions.iter().enumerate() {
            let path = format!("/functions/{i}");
            let mut params = Vec::new();
            for (p, param) in function.params.iter().enumerate() {
                params.push(self.resolve_type(
                    &param.ty,
                    function,
                    &format!("{path}/params/{p}/ty"),
                )?);
            }
            let result =
                self.resolve_type(&function.result, function, &format!("{path}/result"))?;
            self.signatures
                .insert(&function.id, Signature { params, result });
        }
        Ok(())
    }

    fn check_bodies(&mut self) -> Result<(), Diagnostic> {
        for (i, function) in self.program.functions.iter().enumerate() {
            let path = format!("/functions/{i}");
            if !matches!(function.body.last(), Some(Stmt::Return(_))) {
                return Err(Diagnostic::new(
                    "invalid_body",
                    &format!("{path}/body"),
                    "function body must end in exactly one return",
                    Some(&function.id),
                ));
            }
            let signature = &self.signatures[function.id.as_str()];
            let result = signature.result;
            let mut locals = BTreeMap::new();
            let mut local_names = BTreeSet::new();
            let mut param_types = BTreeMap::new();
            for (p, (param, ty)) in function
                .params
                .iter()
                .zip(signature.params.iter())
                .enumerate()
            {
                add_local(
                    param,
                    *ty,
                    &mut locals,
                    &mut local_names,
                    &format!("{path}/params/{p}"),
                    &function.id,
                )?;
                param_types.insert(param.id.as_str(), *ty);
            }
            for (s, stmt) in function.body.iter().enumerate() {
                let stmt_path = format!("{path}/body/{s}");
                match stmt {
                    Stmt::Let { binding, value } => {
                        let ty = self.resolve_type(
                            &binding.ty,
                            function,
                            &format!("{stmt_path}/let/binding/ty"),
                        )?;
                        let value_path = format!("{stmt_path}/let/value");
                        let actual =
                            self.check_expr(value, function, &locals, &local_names, &value_path)?;
                        self.require_compatible(ty, actual, &value_path, &function.id)?;
                        add_local(
                            binding,
                            ty,
                            &mut locals,
                            &mut local_names,
                            &format!("{stmt_path}/let/binding"),
                            &function.id,
                        )?;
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
                        let index_ty = self.resolve_type(
                            &index.ty,
                            function,
                            &format!("{stmt_path}/for_range/index/ty"),
                        )?;
                        if !index_ty
                            .as_primitive()
                            .map(Primitive::is_integer)
                            .unwrap_or(false)
                        {
                            return Err(Diagnostic::new(
                                "type_mismatch",
                                &format!("{stmt_path}/for_range/index/ty"),
                                "for_range index must have an integer primitive type",
                                Some(&function.id),
                            ));
                        }
                        let start_path = format!("{stmt_path}/for_range/start");
                        let start_ty =
                            self.check_expr(start, function, &locals, &local_names, &start_path)?;
                        self.require_compatible(index_ty, start_ty, &start_path, &function.id)?;
                        let end_path = format!("{stmt_path}/for_range/end");
                        let end_ty =
                            self.check_expr(end, function, &locals, &local_names, &end_path)?;
                        self.require_compatible(index_ty, end_ty, &end_path, &function.id)?;
                        let acc_ty = self.resolve_type(
                            &acc.ty,
                            function,
                            &format!("{stmt_path}/for_range/acc/ty"),
                        )?;
                        let init_path = format!("{stmt_path}/for_range/init");
                        let init_ty =
                            self.check_expr(init, function, &locals, &local_names, &init_path)?;
                        self.require_compatible(acc_ty, init_ty, &init_path, &function.id)?;

                        let mut loop_locals = locals.clone();
                        let mut loop_names = local_names.clone();
                        add_local(
                            index,
                            index_ty,
                            &mut loop_locals,
                            &mut loop_names,
                            &format!("{stmt_path}/for_range/index"),
                            &function.id,
                        )?;
                        add_local(
                            acc,
                            acc_ty,
                            &mut loop_locals,
                            &mut loop_names,
                            &format!("{stmt_path}/for_range/acc"),
                            &function.id,
                        )?;
                        let step_path = format!("{stmt_path}/for_range/step");
                        let step_ty =
                            self.check_expr(step, function, &loop_locals, &loop_names, &step_path)?;
                        self.require_compatible(acc_ty, step_ty, &step_path, &function.id)?;
                        if let Some(inv) = invariant {
                            let inv_path = format!("{stmt_path}/for_range/invariant");
                            let mut inv_params = param_types.clone();
                            inv_params.insert(index.id.as_str(), index_ty);
                            inv_params.insert(acc.id.as_str(), acc_ty);
                            let inv_ty =
                                self.check_pred(inv, function, &inv_params, None, &inv_path)?;
                            require_same(
                                ValueType::Prim(Primitive::Bool),
                                inv_ty,
                                &inv_path,
                                &function.id,
                            )?;
                        }
                        add_local(
                            acc,
                            acc_ty,
                            &mut locals,
                            &mut local_names,
                            &format!("{stmt_path}/for_range/acc"),
                            &function.id,
                        )?;
                    }
                    Stmt::Return(expr) => {
                        if s + 1 != function.body.len() {
                            return Err(Diagnostic::new(
                                "invalid_body",
                                &stmt_path,
                                "return must be the final statement",
                                Some(&function.id),
                            ));
                        }
                        let return_path = format!("{stmt_path}/return");
                        let actual =
                            self.check_expr(expr, function, &locals, &local_names, &return_path)?;
                        self.require_compatible(result, actual, &return_path, &function.id)?;
                    }
                }
            }
            for (r, pred) in function.requires.iter().enumerate() {
                let pred_path = format!("{path}/requires/{r}");
                let actual = self.check_pred(pred, function, &param_types, None, &pred_path)?;
                require_same(
                    ValueType::Prim(Primitive::Bool),
                    actual,
                    &pred_path,
                    &function.id,
                )?;
            }
            for (e, pred) in function.ensures.iter().enumerate() {
                let pred_path = format!("{path}/ensures/{e}");
                let actual =
                    self.check_pred(pred, function, &param_types, Some(result), &pred_path)?;
                require_same(
                    ValueType::Prim(Primitive::Bool),
                    actual,
                    &pred_path,
                    &function.id,
                )?;
            }
        }
        Ok(())
    }

    fn require_compatible(
        &self,
        expected: ValueType<'a>,
        actual: ExprType<'a>,
        path: &str,
        owner: &str,
    ) -> Result<(), Diagnostic> {
        match actual {
            ExprType::Exact(actual_vt) => require_same(expected, actual_vt, path, owner),
            ExprType::ArrayLit { elem, len } => {
                if let ValueType::L1(id) = expected {
                    if let L1Type::Array {
                        elem: expected_elem,
                        len: expected_len,
                    } = self.l1_def(id)
                    {
                        let expected_elem_vt = self.type_ref_value_type(expected_elem);
                        if expected_elem_vt == elem && *expected_len == len {
                            return Ok(());
                        }
                    }
                }
                Err(Diagnostic::new(
                    "type_mismatch",
                    path,
                    format!("expected {expected:?}, found array literal of length {len}"),
                    Some(owner),
                ))
            }
        }
    }

    fn unify_expr_types(
        &self,
        left: ExprType<'a>,
        right: ExprType<'a>,
        path: &str,
        owner: &str,
    ) -> Result<ExprType<'a>, Diagnostic> {
        match (left, right) {
            (ExprType::Exact(l), ExprType::Exact(r)) => {
                require_same(l, r, path, owner)?;
                Ok(ExprType::Exact(l))
            }
            (ExprType::Exact(vt), lit @ ExprType::ArrayLit { .. })
            | (lit @ ExprType::ArrayLit { .. }, ExprType::Exact(vt)) => {
                self.require_compatible(vt, lit, path, owner)?;
                Ok(ExprType::Exact(vt))
            }
            (
                ExprType::ArrayLit {
                    elem: l_elem,
                    len: l_len,
                },
                ExprType::ArrayLit {
                    elem: r_elem,
                    len: r_len,
                },
            ) => {
                if l_elem == r_elem && l_len == r_len {
                    Ok(ExprType::ArrayLit {
                        elem: l_elem,
                        len: l_len,
                    })
                } else {
                    Err(Diagnostic::new(
                        "type_mismatch",
                        path,
                        format!("incompatible array literals (lengths {l_len} and {r_len})"),
                        Some(owner),
                    ))
                }
            }
        }
    }

    fn check_expr(
        &mut self,
        expr: &'a Expr,
        function: &'a Function,
        locals: &BTreeMap<&'a str, ValueType<'a>>,
        local_names: &BTreeSet<&'a str>,
        path: &str,
    ) -> Result<ExprType<'a>, Diagnostic> {
        match expr {
            Expr::Read(id) => {
                let path = format!("{path}/read");
                if !matches!(self.entity(id, &path, &function.id)?, Entity::Binding) {
                    return Err(wrong_kind(id, "binding", &path, &function.id));
                }
                let ty = locals.get(id.as_str()).ok_or_else(|| {
                    Diagnostic::new(
                        "out_of_scope",
                        &path,
                        format!("binding {id} is not in scope"),
                        Some(&function.id),
                    )
                })?;
                self.edge(&function.id, id, EdgeKind::Read);
                Ok(ExprType::Exact(*ty))
            }
            Expr::Int { ty, value } => {
                if !valid_literal(*ty, value) {
                    return Err(Diagnostic::new(
                        "invalid_literal",
                        &format!("{path}/int"),
                        "integer literal must be canonical and representable by its integer primitive",
                        Some(&function.id),
                    ));
                }
                Ok(ExprType::Exact(ValueType::Prim(*ty)))
            }
            Expr::Bool(_) => Ok(ExprType::Exact(ValueType::Prim(Primitive::Bool))),
            Expr::Unit => Ok(ExprType::Exact(ValueType::Prim(Primitive::Unit))),
            Expr::Binary { op, left, right } => {
                let left_ty = self.check_expr(
                    left,
                    function,
                    locals,
                    local_names,
                    &format!("{path}/binary/left"),
                )?;
                let right_ty = self.check_expr(
                    right,
                    function,
                    locals,
                    local_names,
                    &format!("{path}/binary/right"),
                )?;
                let unified = self.unify_expr_types(left_ty, right_ty, path, &function.id)?;
                let vt = match unified {
                    ExprType::Exact(vt) => vt,
                    ExprType::ArrayLit { .. } => {
                        return Err(Diagnostic::new(
                            "type_mismatch",
                            &format!("{path}/binary/op"),
                            "binary operators require a concrete named or primitive type",
                            Some(&function.id),
                        ));
                    }
                };
                check_binary_types(*op, vt, vt, path, &function.id).map(ExprType::Exact)
            }
            Expr::Call {
                function: target_id,
                args,
            } => {
                let target_path = format!("{path}/call/function");
                let Entity::Function(target) =
                    self.entity(target_id, &target_path, &function.id)?
                else {
                    return Err(wrong_kind(
                        target_id,
                        "function",
                        &target_path,
                        &function.id,
                    ));
                };
                self.check_access(&function.id, &function.module, &target.module, &target_path)?;
                let signature = &self.signatures[target_id.as_str()];
                let result = signature.result;
                if args.len() != signature.params.len() {
                    return Err(Diagnostic::new(
                        "arity",
                        &format!("{path}/call/args"),
                        format!(
                            "expected {} arguments, got {}",
                            signature.params.len(),
                            args.len()
                        ),
                        Some(&function.id),
                    ));
                }
                for (a, arg) in args.iter().enumerate() {
                    let expected = self.signatures[target_id.as_str()].params[a];
                    let arg_path = format!("{path}/call/args/{a}");
                    let actual = self.check_expr(arg, function, locals, local_names, &arg_path)?;
                    self.require_compatible(expected, actual, &arg_path, &function.id)?;
                }
                self.edge(&function.id, target_id, EdgeKind::Call);
                Ok(ExprType::Exact(result))
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let condition_path = format!("{path}/if/condition");
                let actual =
                    self.check_expr(condition, function, locals, local_names, &condition_path)?;
                self.require_compatible(
                    ValueType::Prim(Primitive::Bool),
                    actual,
                    &condition_path,
                    &function.id,
                )?;
                let then_ty = self.check_expr(
                    then_branch,
                    function,
                    locals,
                    local_names,
                    &format!("{path}/if/then_branch"),
                )?;
                let else_path = format!("{path}/if/else_branch");
                let else_ty =
                    self.check_expr(else_branch, function, locals, local_names, &else_path)?;
                self.unify_expr_types(then_ty, else_ty, &else_path, &function.id)
            }
            Expr::Widen { ty, value } | Expr::Convert { ty, value } => {
                let widen = matches!(expr, Expr::Widen { .. });
                let variant = if widen { "widen" } else { "convert" };
                let value_path = format!("{path}/{variant}/value");
                let source = self.check_expr(value, function, locals, local_names, &value_path)?;
                let ExprType::Exact(source_vt) = source else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &value_path,
                        "integer conversions require integer source and target",
                        Some(&function.id),
                    ));
                };
                check_conversion(widen, source_vt, *ty, path, &function.id).map(ExprType::Exact)
            }
            Expr::ArrayLit { elem_ty, items } => {
                let elem =
                    self.resolve_type(elem_ty, function, &format!("{path}/array_lit/elem_ty"))?;
                if items.is_empty() || items.len() > MAX_ARRAY_LEN {
                    return Err(Diagnostic::new(
                        "invalid_type",
                        &format!("{path}/array_lit/items"),
                        format!("array literal length must be in 1..={MAX_ARRAY_LEN}"),
                        Some(&function.id),
                    ));
                }
                for (idx, item) in items.iter().enumerate() {
                    let item_path = format!("{path}/array_lit/items/{idx}");
                    let item_ty =
                        self.check_expr(item, function, locals, local_names, &item_path)?;
                    self.require_compatible(elem, item_ty, &item_path, &function.id)?;
                }
                Ok(ExprType::ArrayLit {
                    elem,
                    len: items.len(),
                })
            }
            Expr::Index { array, index } => {
                let array_path = format!("{path}/index/array");
                let array_ty =
                    self.check_expr(array, function, locals, local_names, &array_path)?;
                let elem = match array_ty {
                    ExprType::Exact(ValueType::L1(id)) => match self.l1_def(id) {
                        L1Type::Array { elem, .. } => self.type_ref_value_type(elem),
                        _ => {
                            return Err(Diagnostic::new(
                                "type_mismatch",
                                &array_path,
                                "index target must have an array type",
                                Some(&function.id),
                            ));
                        }
                    },
                    ExprType::ArrayLit { elem, .. } => elem,
                    _ => {
                        return Err(Diagnostic::new(
                            "type_mismatch",
                            &array_path,
                            "index target must have an array type",
                            Some(&function.id),
                        ));
                    }
                };
                let index_path = format!("{path}/index/index");
                let idx_ty = self.check_expr(index, function, locals, local_names, &index_path)?;
                match idx_ty {
                    ExprType::Exact(ValueType::Prim(p)) if p.is_integer() => {
                        Ok(ExprType::Exact(elem))
                    }
                    _ => Err(Diagnostic::new(
                        "type_mismatch",
                        &index_path,
                        "array index must have an integer primitive type",
                        Some(&function.id),
                    )),
                }
            }
            Expr::RecordLit { ty, fields } => {
                let ty_path = format!("{path}/record_lit/ty");
                let ValueType::L1(ty_id) =
                    self.resolve_type(&TypeRef::Named(ty.clone()), function, &ty_path)?
                else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &ty_path,
                        "record literal must reference an L1 record type",
                        Some(&function.id),
                    ));
                };
                let L1Type::Record { fields: def_fields } = self.l1_def(ty_id) else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &ty_path,
                        "record literal must reference an L1 record type",
                        Some(&function.id),
                    ));
                };
                let expected_map: BTreeMap<&str, ValueType<'a>> = def_fields
                    .iter()
                    .map(|f| (f.name.as_str(), self.type_ref_value_type(&f.ty)))
                    .collect();
                let mut seen = BTreeSet::new();
                for (f, init) in fields.iter().enumerate() {
                    let fpath = format!("{path}/record_lit/fields/{f}");
                    let Some(&expected_ty) = expected_map.get(init.field.as_str()) else {
                        return Err(Diagnostic::new(
                            "unknown_field",
                            &format!("{fpath}/field"),
                            format!("unknown field {} on record {ty_id}", init.field),
                            Some(&function.id),
                        ));
                    };
                    if !seen.insert(init.field.as_str()) {
                        return Err(Diagnostic::new(
                            "duplicate_field",
                            &format!("{fpath}/field"),
                            format!("duplicate field {} in record literal", init.field),
                            Some(&function.id),
                        ));
                    }
                    let vpath = format!("{fpath}/value");
                    let actual =
                        self.check_expr(&init.value, function, locals, local_names, &vpath)?;
                    self.require_compatible(expected_ty, actual, &vpath, &function.id)?;
                }
                if seen.len() != expected_map.len() {
                    return Err(Diagnostic::new(
                        "missing_field",
                        &format!("{path}/record_lit/fields"),
                        format!("record literal for {ty_id} is missing required fields"),
                        Some(&function.id),
                    ));
                }
                Ok(ExprType::Exact(ValueType::L1(ty_id)))
            }
            Expr::Field { record, field } => {
                let rec_path = format!("{path}/field/record");
                let rec_ty = self.check_expr(record, function, locals, local_names, &rec_path)?;
                let ExprType::Exact(ValueType::L1(ty_id)) = rec_ty else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &rec_path,
                        "field access requires a record type",
                        Some(&function.id),
                    ));
                };
                let L1Type::Record { fields } = self.l1_def(ty_id) else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &rec_path,
                        "field access requires a record type",
                        Some(&function.id),
                    ));
                };
                let field_def = fields.iter().find(|f| f.name == *field).ok_or_else(|| {
                    Diagnostic::new(
                        "unknown_field",
                        &format!("{path}/field/field"),
                        format!("unknown field {field} on record {ty_id}"),
                        Some(&function.id),
                    )
                })?;
                Ok(ExprType::Exact(self.type_ref_value_type(&field_def.ty)))
            }
            Expr::Variant {
                ty,
                variant,
                payload,
            } => {
                let ty_path = format!("{path}/variant/ty");
                let ValueType::L1(ty_id) =
                    self.resolve_type(&TypeRef::Named(ty.clone()), function, &ty_path)?
                else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &ty_path,
                        "variant constructor must reference an L1 enum type",
                        Some(&function.id),
                    ));
                };
                let L1Type::Enum { variants } = self.l1_def(ty_id) else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &ty_path,
                        "variant constructor must reference an L1 enum type",
                        Some(&function.id),
                    ));
                };
                let vdef = variants
                    .iter()
                    .find(|v| v.name == *variant)
                    .ok_or_else(|| {
                        Diagnostic::new(
                            "unknown_variant",
                            &format!("{path}/variant/variant"),
                            format!("unknown variant {variant} on enum {ty_id}"),
                            Some(&function.id),
                        )
                    })?;
                match (&vdef.payload, payload) {
                    (Some(expected_ref), Some(expr)) => {
                        let expected_vt = self.type_ref_value_type(expected_ref);
                        let ppath = format!("{path}/variant/payload");
                        let actual =
                            self.check_expr(expr, function, locals, local_names, &ppath)?;
                        self.require_compatible(expected_vt, actual, &ppath, &function.id)?;
                    }
                    (None, None) => {}
                    _ => {
                        return Err(Diagnostic::new(
                            "type_mismatch",
                            &format!("{path}/variant/payload"),
                            format!("payload presence mismatch for variant {variant}"),
                            Some(&function.id),
                        ));
                    }
                }
                Ok(ExprType::Exact(ValueType::L1(ty_id)))
            }
            Expr::Match { scrutinee, arms } => {
                let scrut_path = format!("{path}/match/scrutinee");
                let scrut_ty =
                    self.check_expr(scrutinee, function, locals, local_names, &scrut_path)?;
                let ExprType::Exact(ValueType::L1(enum_id)) = scrut_ty else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &scrut_path,
                        "match scrutinee must have an L1 enum type",
                        Some(&function.id),
                    ));
                };
                let L1Type::Enum { variants } = self.l1_def(enum_id) else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        &scrut_path,
                        "match scrutinee must have an L1 enum type",
                        Some(&function.id),
                    ));
                };
                let variant_map: BTreeMap<&str, Option<ValueType<'a>>> = variants
                    .iter()
                    .map(|v| {
                        (
                            v.name.as_str(),
                            v.payload.as_ref().map(|p| self.type_ref_value_type(p)),
                        )
                    })
                    .collect();
                let mut seen = BTreeSet::new();
                let mut result_ty: Option<ExprType<'a>> = None;
                for (a, arm) in arms.iter().enumerate() {
                    let arm_path = format!("{path}/match/arms/{a}");
                    let Some(&expected_payload) = variant_map.get(arm.variant.as_str()) else {
                        return Err(Diagnostic::new(
                            "unknown_variant",
                            &format!("{arm_path}/variant"),
                            format!("unknown variant {} for enum {enum_id}", arm.variant),
                            Some(&function.id),
                        ));
                    };
                    if !seen.insert(arm.variant.as_str()) {
                        return Err(Diagnostic::new(
                            "duplicate_variant",
                            &format!("{arm_path}/variant"),
                            format!("duplicate match arm for variant {}", arm.variant),
                            Some(&function.id),
                        ));
                    }
                    let mut arm_locals = locals.clone();
                    let mut arm_names = local_names.clone();
                    match (expected_payload, &arm.binding) {
                        (Some(payload_vt), Some(binding)) => {
                            let binding_vt = self.resolve_type(
                                &binding.ty,
                                function,
                                &format!("{arm_path}/binding/ty"),
                            )?;
                            require_same(
                                payload_vt,
                                binding_vt,
                                &format!("{arm_path}/binding/ty"),
                                &function.id,
                            )?;
                            add_local(
                                binding,
                                binding_vt,
                                &mut arm_locals,
                                &mut arm_names,
                                &format!("{arm_path}/binding"),
                                &function.id,
                            )?;
                        }
                        (None, None) => {}
                        _ => {
                            return Err(Diagnostic::new(
                                "type_mismatch",
                                &format!("{arm_path}/binding"),
                                format!("match arm binding mismatch for variant {}", arm.variant),
                                Some(&function.id),
                            ));
                        }
                    }
                    let body_path = format!("{arm_path}/body");
                    let body_ty =
                        self.check_expr(&arm.body, function, &arm_locals, &arm_names, &body_path)?;
                    result_ty = Some(match result_ty {
                        None => body_ty,
                        Some(prev) => {
                            self.unify_expr_types(prev, body_ty, &body_path, &function.id)?
                        }
                    });
                }
                if seen.len() != variant_map.len() {
                    return Err(Diagnostic::new(
                        "non_exhaustive_match",
                        &format!("{path}/match/arms"),
                        format!("match on enum {enum_id} must cover all variants"),
                        Some(&function.id),
                    ));
                }
                Ok(result_ty.expect("non-empty enum has at least one arm"))
            }
        }
    }

    fn check_pred(
        &mut self,
        pred: &Pred,
        function: &Function,
        params: &BTreeMap<&str, ValueType<'a>>,
        result: Option<ValueType<'a>>,
        path: &str,
    ) -> Result<ValueType<'a>, Diagnostic> {
        match pred {
            Pred::Param(id) => {
                let param_path = format!("{path}/param");
                if !matches!(self.entity(id, &param_path, &function.id)?, Entity::Binding) {
                    return Err(wrong_kind(id, "binding", &param_path, &function.id));
                }
                let ty = params.get(id.as_str()).ok_or_else(|| {
                    Diagnostic::new(
                        "out_of_scope",
                        &param_path,
                        format!("binding {id} is not a parameter of this function"),
                        Some(&function.id),
                    )
                })?;
                self.edge(&function.id, id, EdgeKind::Read);
                Ok(*ty)
            }
            Pred::Result => result.ok_or_else(|| {
                Diagnostic::new(
                    "out_of_scope",
                    &format!("{path}/result"),
                    "result is only allowed inside ensures clauses",
                    Some(&function.id),
                )
            }),
            Pred::Int { ty, value } => {
                if !valid_literal(*ty, value) {
                    return Err(Diagnostic::new(
                        "invalid_literal",
                        &format!("{path}/int"),
                        "integer literal must be canonical and representable by its integer primitive",
                        Some(&function.id),
                    ));
                }
                Ok(ValueType::Prim(*ty))
            }
            Pred::Bool(_) => Ok(ValueType::Prim(Primitive::Bool)),
            Pred::Unit => Ok(ValueType::Prim(Primitive::Unit)),
            Pred::Not(inner) => {
                let inner_path = format!("{path}/not");
                let ty = self.check_pred(inner, function, params, result, &inner_path)?;
                require_same(
                    ValueType::Prim(Primitive::Bool),
                    ty,
                    &inner_path,
                    &function.id,
                )?;
                Ok(ValueType::Prim(Primitive::Bool))
            }
            Pred::Implies { left, right } => {
                let left_path = format!("{path}/implies/left");
                let left_ty = self.check_pred(left, function, params, result, &left_path)?;
                require_same(
                    ValueType::Prim(Primitive::Bool),
                    left_ty,
                    &left_path,
                    &function.id,
                )?;
                let right_path = format!("{path}/implies/right");
                let right_ty = self.check_pred(right, function, params, result, &right_path)?;
                require_same(
                    ValueType::Prim(Primitive::Bool),
                    right_ty,
                    &right_path,
                    &function.id,
                )?;
                Ok(ValueType::Prim(Primitive::Bool))
            }
            Pred::Binary { op, left, right } => {
                let left_ty = self.check_pred(
                    left,
                    function,
                    params,
                    result,
                    &format!("{path}/binary/left"),
                )?;
                let right_ty = self.check_pred(
                    right,
                    function,
                    params,
                    result,
                    &format!("{path}/binary/right"),
                )?;
                check_binary_types(*op, left_ty, right_ty, path, &function.id)
            }
            Pred::Widen { ty, value } => {
                let value_path = format!("{path}/widen/value");
                let source = self.check_pred(value, function, params, result, &value_path)?;
                check_conversion(true, source, *ty, path, &function.id)
            }
        }
    }

    fn check_call_graph(&self) -> Result<(), Diagnostic> {
        // Kahn's algorithm has bounded stack usage even for a long call chain.
        let mut degrees: BTreeMap<&str, usize> = self
            .program
            .functions
            .iter()
            .map(|function| (function.id.as_str(), 0))
            .collect();
        let mut successors: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for edge in self.edges.iter().filter(|edge| edge.kind == EdgeKind::Call) {
            *degrees
                .get_mut(edge.target.as_str())
                .expect("resolved function") += 1;
            successors
                .entry(edge.source.as_str())
                .or_default()
                .push(edge.target.as_str());
        }
        let mut ready: VecDeque<_> = degrees
            .iter()
            .filter_map(|(&id, &degree)| (degree == 0).then_some(id))
            .collect();
        while let Some(id) = ready.pop_front() {
            if let Some(targets) = successors.get(id) {
                for target in targets {
                    let degree = degrees.get_mut(target).expect("resolved function");
                    *degree -= 1;
                    if *degree == 0 {
                        ready.push_back(target);
                    }
                }
            }
        }
        if degrees.values().any(|&degree| degree > 0) {
            return Err(Diagnostic::new(
                "recursion",
                "/functions",
                "call graph must be acyclic",
                None,
            ));
        }
        Ok(())
    }

    fn into_indexes(self) -> Indexes {
        let mut indexes = Indexes {
            names: self.names,
            ..Indexes::default()
        };
        for edge in self.edges {
            indexes
                .forward
                .entry(edge.source.clone())
                .or_default()
                .push(edge.clone());
            indexes
                .reverse
                .entry(edge.target.clone())
                .or_default()
                .push(edge);
        }
        indexes
    }
}

fn wrong_kind(id: &str, expected: &str, path: &str, owner: &str) -> Diagnostic {
    Diagnostic::new(
        "wrong_kind",
        path,
        format!("reference {id} must identify a {expected}"),
        Some(owner),
    )
}

fn duplicate_name(name: &str, path: &str, entity: &str) -> Diagnostic {
    Diagnostic::new(
        "duplicate_name",
        &format!("{path}/name"),
        format!("duplicate name {name} in namespace"),
        Some(entity),
    )
}

fn add_local<'a>(
    binding: &'a Binding,
    ty: ValueType<'a>,
    locals: &mut BTreeMap<&'a str, ValueType<'a>>,
    names: &mut BTreeSet<&'a str>,
    path: &str,
    owner: &str,
) -> Result<(), Diagnostic> {
    if !names.insert(&binding.name) {
        return Err(duplicate_name(&binding.name, path, owner));
    }
    locals.insert(&binding.id, ty);
    Ok(())
}

fn check_binary_types<'a>(
    op: Op,
    left_ty: ValueType<'a>,
    right_ty: ValueType<'a>,
    path: &str,
    owner: &str,
) -> Result<ValueType<'a>, Diagnostic> {
    require_same(left_ty, right_ty, path, owner)?;
    match op {
        Op::Add | Op::Sub | Op::Mul | Op::Div
            if left_ty
                .as_primitive()
                .map(Primitive::is_integer)
                .unwrap_or(false) =>
        {
            Ok(left_ty)
        }
        Op::Lt
            if left_ty
                .as_primitive()
                .map(Primitive::is_integer)
                .unwrap_or(false) =>
        {
            Ok(ValueType::Prim(Primitive::Bool))
        }
        Op::Eq => Ok(ValueType::Prim(Primitive::Bool)),
        Op::And | Op::Or if left_ty.is_bool() => Ok(ValueType::Prim(Primitive::Bool)),
        _ => Err(Diagnostic::new(
            "type_mismatch",
            &format!("{path}/binary/op"),
            format!("operator {op:?} is not defined on {left_ty:?}"),
            Some(owner),
        )),
    }
}

fn check_conversion<'a>(
    widen: bool,
    source: ValueType<'a>,
    target: Primitive,
    path: &str,
    owner: &str,
) -> Result<ValueType<'a>, Diagnostic> {
    let (Some(source_prim), Some((target_min, target_max))) =
        (source.as_primitive(), target.integer_bounds())
    else {
        return Err(Diagnostic::new(
            "type_mismatch",
            path,
            "integer conversions require integer source and target",
            Some(owner),
        ));
    };
    let Some((source_min, source_max)) = source_prim.integer_bounds() else {
        return Err(Diagnostic::new(
            "type_mismatch",
            path,
            "integer conversions require integer source and target",
            Some(owner),
        ));
    };
    if widen && (source_min < target_min || source_max > target_max) {
        return Err(Diagnostic::new(
            "type_mismatch",
            path,
            "widen target must contain the entire source primitive domain",
            Some(owner),
        ));
    }
    Ok(ValueType::Prim(target))
}

fn require_same<'a>(
    expected: ValueType<'a>,
    actual: ValueType<'a>,
    path: &str,
    owner: &str,
) -> Result<(), Diagnostic> {
    if expected == actual {
        Ok(())
    } else {
        Err(Diagnostic::new(
            "type_mismatch",
            path,
            format!("expected {expected:?}, found {actual:?}"),
            Some(owner),
        ))
    }
}

pub(crate) fn valid_literal(ty: Primitive, value: &str) -> bool {
    let Some((min, max)) = ty.integer_bounds() else {
        return false;
    };
    if value != "0" {
        let mut digits = value.strip_prefix('-').unwrap_or(value).bytes();
        if !matches!(digits.next(), Some(b'1'..=b'9')) || !digits.all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    value
        .parse::<i128>()
        .map(|number| (min..=max).contains(&number))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Snapshot;

    #[test]
    fn integer_literal_rules() {
        assert!(valid_literal(Primitive::U64, "18446744073709551615"));
        assert!(!valid_literal(Primitive::U64, "18446744073709551616"));
        assert!(valid_literal(Primitive::I64, "-9223372036854775808"));
        assert!(!valid_literal(Primitive::I64, "-9223372036854775809"));
        for invalid in ["-0", "+1", "01", "", "-01", " 0", "１"] {
            assert!(!valid_literal(Primitive::I8, invalid));
        }
        assert!(!valid_literal(Primitive::Bool, "0"));
    }

    #[test]
    fn identifier_rules() {
        assert!(valid_identifier("_"));
        assert!(valid_identifier("abc_123"));
        assert!(valid_identifier(&"a".repeat(64)));
        for invalid in ["", "a-b", "1a", "é", "a b"] {
            assert!(!valid_identifier(invalid));
        }
        assert!(!valid_identifier(&"a".repeat(65)));
    }

    #[test]
    fn recursive_graph_diagnostic_does_not_blame_acyclic_callee() {
        let ty = TypeRef::Primitive(Primitive::U32);
        let call = |id: &str| Expr::Call {
            function: id.into(),
            args: vec![],
        };
        let a = Function {
            schema: 1,
            id: "a".into(),
            module: "m".into(),
            name: "a".into(),
            params: vec![],
            result: ty.clone(),
            body: vec![Stmt::Return(Expr::Int {
                ty: Primitive::U32,
                value: "0".into(),
            })],
            requires: vec![],
            ensures: vec![],
        };
        let z = Function {
            schema: 1,
            id: "z".into(),
            module: "m".into(),
            name: "z".into(),
            params: vec![],
            result: ty,
            body: vec![Stmt::Return(Expr::Binary {
                op: Op::Add,
                left: Box::new(call("z")),
                right: Box::new(call("a")),
            })],
            requires: vec![],
            ensures: vec![],
        };
        let program = Program {
            schema: 1,
            modules: vec![Module {
                schema: 1,
                id: "m".into(),
                name: "m".into(),
                imports: vec![],
            }],
            types: vec![],
            functions: vec![a, z],
        };
        let diagnostic = Snapshot::accept(program).unwrap_err();
        assert_eq!(diagnostic.code, "recursion");
        assert_eq!(diagnostic.entity, None);
    }

    #[test]
    fn predicate_validation_rules() {
        let base_fn = || Function {
            schema: 3,
            id: "f".into(),
            module: "m".into(),
            name: "f".into(),
            params: vec![Binding {
                id: "p".into(),
                name: "p".into(),
                ty: TypeRef::Primitive(Primitive::U16),
            }],
            result: TypeRef::Primitive(Primitive::U32),
            body: vec![
                Stmt::Let {
                    binding: Binding {
                        id: "loc".into(),
                        name: "loc".into(),
                        ty: TypeRef::Primitive(Primitive::U32),
                    },
                    value: Expr::Int {
                        ty: Primitive::U32,
                        value: "1".into(),
                    },
                },
                Stmt::Return(Expr::Read("loc".into())),
            ],
            requires: vec![],
            ensures: vec![],
        };
        let wrap = |f: Function| Program {
            schema: 3,
            modules: vec![Module {
                schema: 1,
                id: "m".into(),
                name: "m".into(),
                imports: vec![],
            }],
            types: vec![],
            functions: vec![f],
        };

        // Result not allowed in requires
        let mut f = base_fn();
        f.requires.push(Pred::Binary {
            op: Op::Eq,
            left: Box::new(Pred::Result),
            right: Box::new(Pred::Int {
                ty: Primitive::U32,
                value: "1".into(),
            }),
        });
        assert_eq!(Snapshot::accept(wrap(f)).unwrap_err().code, "out_of_scope");

        // Let local not allowed in requires/ensures
        let mut f = base_fn();
        f.ensures.push(Pred::Binary {
            op: Op::Eq,
            left: Box::new(Pred::Param("loc".into())),
            right: Box::new(Pred::Result),
        });
        assert_eq!(Snapshot::accept(wrap(f)).unwrap_err().code, "out_of_scope");

        // Non-bool top-level predicate rejected
        let mut f = base_fn();
        f.requires.push(Pred::Param("p".into()));
        assert_eq!(Snapshot::accept(wrap(f)).unwrap_err().code, "type_mismatch");

        // Narrowing widen in predicate rejected
        let mut f = base_fn();
        f.ensures.push(Pred::Binary {
            op: Op::Eq,
            left: Box::new(Pred::Widen {
                ty: Primitive::U8,
                value: Box::new(Pred::Param("p".into())),
            }),
            right: Box::new(Pred::Int {
                ty: Primitive::U8,
                value: "0".into(),
            }),
        });
        assert_eq!(Snapshot::accept(wrap(f)).unwrap_err().code, "type_mismatch");
    }

    #[test]
    fn l1_schema4_validation_rules() {
        // Distinct L1 types are never treated as interchangeable even though both use repr: unit.
        let src = "module m;
type RecA = record { a: u16 };
type RecB = record { a: u16 };
fn bad(x: RecA) -> RecB {
    return x;
}";
        assert_eq!(
            crate::import_source(src, None).unwrap_err().code,
            "type_mismatch"
        );

        // Non-exhaustive match and duplicate arm rejected
        let missing_arm = "module m;
type E = enum { A, B(u16) };
fn f(e: E) -> u16 {
    return match e { A => 1u16 };
}";
        assert_eq!(
            crate::import_source(missing_arm, None).unwrap_err().code,
            "non_exhaustive_match"
        );

        // Recursive L1 type definition rejected
        let recursive = Program {
            schema: 4,
            modules: vec![Module {
                schema: 1,
                id: "m".into(),
                name: "m".into(),
                imports: vec![],
            }],
            types: vec![TypeDef {
                schema: 4,
                id: "t_rec".into(),
                module: "m".into(),
                name: "Rec".into(),
                repr: Primitive::Unit,
                bounds: None,
                l1: Some(L1Type::Record {
                    fields: vec![FieldDef {
                        name: "next".into(),
                        ty: TypeRef::Named("t_rec".into()),
                    }],
                }),
            }],
            functions: vec![],
        };
        assert_eq!(
            Snapshot::accept(recursive).unwrap_err().code,
            "recursive_type"
        );

        // Array length > MAX_ARRAY_LEN rejected
        let too_big_arr = format!("module m; type Big = array<u8, {}>;", MAX_ARRAY_LEN + 1);
        assert_eq!(
            crate::import_source(&too_big_arr, None).unwrap_err().code,
            "invalid_type"
        );

        // `for_range` invariant cannot reference `result`; index goes out of scope after loop
        let bad_inv = "module m;
fn f() -> u32 {
    for i: u32 in 0u32..4u32 acc s: u32 = 0u32 invariant result == 0u32 { s + i }
    return s;
}";
        assert_eq!(
            crate::import_source(bad_inv, None).unwrap_err().code,
            "out_of_scope"
        );

        let idx_oob_scope = "module m;
fn f() -> u32 {
    for i: u32 in 0u32..4u32 acc s: u32 = 0u32 { s + i }
    return i;
}";
        assert_eq!(
            crate::import_source(idx_oob_scope, None).unwrap_err().code,
            "out_of_scope"
        );

        // Schema-4 function using an L1 parameter or body produces schema 4 + TypeUse edges
        let valid = crate::import_source(
            "module m;
type Header = record { magic: u16, len: u8 };
fn magic_of(h: Header) -> u16 {
    return h.magic;
}",
            None,
        )
        .unwrap();
        assert_eq!(valid.program().schema, 4);
        assert_eq!(valid.program().types[0].schema, 4);
        assert_eq!(valid.program().functions[0].schema, 4);
        let fn_id = valid.resolve("m", "magic_of").unwrap();
        let hdr_id = valid.resolve("m", "Header").unwrap();
        assert!(valid
            .dependencies(fn_id)
            .iter()
            .any(|e| e.kind == EdgeKind::TypeUse && e.target == hdr_id));
    }
}
