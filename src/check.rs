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

struct Signature {
    params: Vec<Primitive>,
    result: Primitive,
}

struct Checker<'a> {
    program: &'a Program,
    entities: BTreeMap<&'a str, Entity<'a>>,
    imports: BTreeMap<&'a str, BTreeSet<&'a str>>,
    signatures: BTreeMap<&'a str, Signature>,
    edges: BTreeSet<Edge>,
    names: BTreeMap<String, BTreeMap<String, String>>,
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
    let schema = if program.types.iter().any(|ty| ty.bounds.is_some())
        || program
            .functions
            .iter()
            .any(|function| function.expected_schema() == 2)
    {
        2
    } else {
        1
    };
    check_schema(program.schema, schema, "/schema", None)?;
    checker.register_entities()?;
    checker.check_imports()?;
    checker.check_members()?;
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

    fn register_entities(&mut self) -> Result<(), Diagnostic> {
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
                if ty.bounds.is_some() { 2 } else { 1 },
                &format!("{path}/schema"),
                Some(&ty.id),
            )?;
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
                function.expected_schema(),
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
                if let Stmt::Let { binding, .. } = stmt {
                    self.register(
                        &binding.id,
                        &binding.name,
                        Entity::Binding,
                        &format!("{path}/body/{s}/let/binding"),
                    )?;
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
        owner: &Function,
        target_module: &str,
        path: &str,
    ) -> Result<(), Diagnostic> {
        if owner.module == target_module
            || self.imports[owner.module.as_str()].contains(target_module)
        {
            Ok(())
        } else {
            Err(Diagnostic::new(
                "inaccessible_reference",
                path,
                format!("module {target_module} is not directly imported"),
                Some(&owner.id),
            ))
        }
    }

    fn resolve_type(
        &mut self,
        ty: &TypeRef,
        function: &Function,
        path: &str,
    ) -> Result<Primitive, Diagnostic> {
        match ty {
            TypeRef::Primitive(primitive) => Ok(*primitive),
            TypeRef::Named(id) => {
                let path = format!("{path}/named");
                let Entity::Type(target) = self.entity(id, &path, &function.id)? else {
                    return Err(wrong_kind(id, "type", &path, &function.id));
                };
                self.check_access(function, &target.module, &path)?;
                self.edge(&function.id, id, EdgeKind::TypeUse);
                Ok(target.repr)
            }
        }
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
                        let actual = self.check_expr(value, function, &locals, &value_path)?;
                        require_same(ty, actual, &value_path, &function.id)?;
                        add_local(
                            binding,
                            ty,
                            &mut locals,
                            &mut local_names,
                            &format!("{stmt_path}/let/binding"),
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
                        let actual = self.check_expr(expr, function, &locals, &return_path)?;
                        require_same(result, actual, &return_path, &function.id)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn check_expr(
        &mut self,
        expr: &Expr,
        function: &Function,
        locals: &BTreeMap<&str, Primitive>,
        path: &str,
    ) -> Result<Primitive, Diagnostic> {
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
                Ok(*ty)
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
                Ok(*ty)
            }
            Expr::Bool(_) => Ok(Primitive::Bool),
            Expr::Unit => Ok(Primitive::Unit),
            Expr::Binary { op, left, right } => {
                let left_ty =
                    self.check_expr(left, function, locals, &format!("{path}/binary/left"))?;
                let right_ty =
                    self.check_expr(right, function, locals, &format!("{path}/binary/right"))?;
                require_same(left_ty, right_ty, path, &function.id)?;
                let ty = match op {
                    Op::Add | Op::Sub | Op::Mul | Op::Div if left_ty.is_integer() => left_ty,
                    Op::Lt if left_ty.is_integer() => Primitive::Bool,
                    Op::Eq => Primitive::Bool,
                    Op::And | Op::Or if left_ty == Primitive::Bool => Primitive::Bool,
                    _ => {
                        return Err(Diagnostic::new(
                            "type_mismatch",
                            &format!("{path}/binary/op"),
                            format!("operator {op:?} is not defined on {left_ty:?}"),
                            Some(&function.id),
                        ))
                    }
                };
                Ok(ty)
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
                self.check_access(function, &target.module, &target_path)?;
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
                    let actual = self.check_expr(arg, function, locals, &arg_path)?;
                    require_same(expected, actual, &arg_path, &function.id)?;
                }
                self.edge(&function.id, target_id, EdgeKind::Call);
                Ok(result)
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let condition_path = format!("{path}/if/condition");
                let actual = self.check_expr(condition, function, locals, &condition_path)?;
                require_same(Primitive::Bool, actual, &condition_path, &function.id)?;
                let then_ty = self.check_expr(
                    then_branch,
                    function,
                    locals,
                    &format!("{path}/if/then_branch"),
                )?;
                let else_path = format!("{path}/if/else_branch");
                let else_ty = self.check_expr(else_branch, function, locals, &else_path)?;
                require_same(then_ty, else_ty, &else_path, &function.id)?;
                Ok(then_ty)
            }
            Expr::Widen { ty, value } | Expr::Convert { ty, value } => {
                let widen = matches!(expr, Expr::Widen { .. });
                let variant = if widen { "widen" } else { "convert" };
                let value_path = format!("{path}/{variant}/value");
                let source = self.check_expr(value, function, locals, &value_path)?;
                let (Some((source_min, source_max)), Some((target_min, target_max))) =
                    (source.integer_bounds(), ty.integer_bounds())
                else {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        path,
                        "integer conversions require integer source and target",
                        Some(&function.id),
                    ));
                };
                if widen && (source_min < target_min || source_max > target_max) {
                    return Err(Diagnostic::new(
                        "type_mismatch",
                        path,
                        "widen target must contain the entire source primitive domain",
                        Some(&function.id),
                    ));
                }
                Ok(*ty)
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
    ty: Primitive,
    locals: &mut BTreeMap<&'a str, Primitive>,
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

fn require_same(
    expected: Primitive,
    actual: Primitive,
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
}
