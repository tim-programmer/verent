//! Fixture constructions derived from the version 1 data grammar and type rules.
use verent::{Binding, Expr, Function, Module, Op, Primitive, Program, Stmt, TypeDef, TypeRef};

pub fn module(id: &str, name: &str, imports: &[&str]) -> Module {
    Module {
        schema: 1,
        id: id.into(),
        name: name.into(),
        imports: imports.iter().map(|id| (*id).into()).collect(),
    }
}

pub fn primitive(ty: Primitive) -> TypeRef {
    TypeRef::Primitive(ty)
}

pub fn named(id: &str) -> TypeRef {
    TypeRef::Named(id.into())
}

pub fn alias(id: &str, module: &str, name: &str, repr: Primitive) -> TypeDef {
    TypeDef {
        schema: 1,
        id: id.into(),
        module: module.into(),
        name: name.into(),
        repr,
        bounds: None,
        l1: None,
    }
}

pub fn binding(id: &str, name: &str, ty: TypeRef) -> Binding {
    Binding {
        id: id.into(),
        name: name.into(),
        ty,
    }
}

pub fn int(ty: Primitive, value: &str) -> Expr {
    Expr::Int {
        ty,
        value: value.into(),
    }
}

pub fn read(id: &str) -> Expr {
    Expr::Read(id.into())
}

pub fn binary(op: Op, left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

pub fn call(function: &str, args: Vec<Expr>) -> Expr {
    Expr::Call {
        function: function.into(),
        args,
    }
}

pub fn function(
    id: &str,
    module: &str,
    name: &str,
    params: Vec<Binding>,
    result: TypeRef,
    body: Vec<Stmt>,
) -> Function {
    Function {
        schema: 1,
        id: id.into(),
        module: module.into(),
        name: name.into(),
        params,
        result,
        body,
        requires: Vec::new(),
        ensures: Vec::new(),
    }
}

pub fn empty() -> Program {
    Program {
        schema: 1,
        modules: vec![],
        types: vec![],
        functions: vec![],
    }
}

pub fn one_function(result: TypeRef, expression: Expr) -> Program {
    Program {
        schema: 1,
        modules: vec![module("m", "arithmetic", &[])],
        types: vec![],
        functions: vec![function(
            "f",
            "m",
            "value",
            vec![],
            result,
            vec![Stmt::Return(expression)],
        )],
    }
}

/// add(a: u32, b: u32) -> u32
pub fn add() -> Program {
    Program {
        schema: 1,
        modules: vec![module("m", "arithmetic", &[])],
        types: vec![],
        functions: vec![function(
            "f_add",
            "m",
            "add",
            vec![
                binding("a", "a", primitive(Primitive::U32)),
                binding("b", "b", primitive(Primitive::U32)),
            ],
            primitive(Primitive::U32),
            vec![Stmt::Return(binary(Op::Add, read("a"), read("b")))],
        )],
    }
}

pub fn scalar_aliases() -> Program {
    let mut program = add();
    program.types = vec![
        alias("t", "m", "Count", Primitive::U32),
        alias("t_other", "m", "Other", Primitive::U32),
    ];
    program.functions[0].params[0].ty = named("t");
    program.functions[0].result = named("t_other");
    program
}

pub fn locals() -> Program {
    let mut program = scalar_aliases();
    program.functions[0].body = vec![
        Stmt::Let {
            binding: binding("first", "first", named("t")),
            value: read("a"),
        },
        Stmt::Let {
            binding: binding("second", "second", primitive(Primitive::U32)),
            value: read("first"),
        },
        Stmt::Return(binary(Op::Add, read("second"), read("second"))),
    ];
    program
}

pub fn qualified_calls() -> Program {
    let mut program = locals();
    // Deliberately unsorted IDs, including imports.
    program.modules.push(module("z", "client", &["aux", "m"]));
    program.modules.push(module("aux", "auxiliary", &[]));
    program.functions.push(function(
        "f_call",
        "z",
        "run",
        vec![],
        named("t_other"),
        vec![Stmt::Return(call(
            "f_add",
            vec![int(Primitive::U32, "1"), int(Primitive::U32, "2")],
        ))],
    ));
    program
}

pub fn distinct_module_names() -> Program {
    let mut program = qualified_calls();
    program.functions[1].name = "add".into();
    program
        .types
        .push(alias("t_aux", "aux", "Count", Primitive::Bool));
    program
}

pub fn duplicate_id() -> Program {
    let mut program = add();
    program.functions[0].params[0].id = "m".into();
    program
}

pub fn duplicate_name() -> Program {
    let mut program = add();
    program
        .types
        .push(alias("type_add", "m", "add", Primitive::U32));
    program
}

pub fn dangling_type() -> Program {
    let mut program = add();
    program.functions[0].result = named("absent");
    program
}

pub fn wrong_kind() -> Program {
    let mut program = add();
    program.functions[0].result = named("f_add");
    program
}

pub fn out_of_scope_read() -> Program {
    let mut program = qualified_calls();
    program.functions[1].body = vec![Stmt::Return(read("a"))];
    program
}

pub fn mismatched_return() -> Program {
    let mut program = add();
    program.functions[0].body = vec![Stmt::Return(Expr::Bool(true))];
    program
}

pub fn bad_arity() -> Program {
    let mut program = qualified_calls();
    program.functions[1].body = vec![Stmt::Return(call("f_add", vec![]))];
    program
}

pub fn recursion() -> Program {
    let mut program = add();
    program.functions[0].body = vec![Stmt::Return(call("f_add", vec![read("a"), read("b")]))];
    program
}

pub fn malformed_body() -> Program {
    let mut program = add();
    program.functions[0].body.clear();
    program
}
