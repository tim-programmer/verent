use verent::{
    Binding, Edge, EdgeKind, Expr, Function, Module, Op, Primitive, Program, Snapshot, Stmt,
    TypeRef,
};

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Build the semantic graph directly with caller-allocated stable IDs.
    let ty = TypeRef::Primitive(Primitive::U32);
    let module = Module {
        schema: 1,
        id: "mod_arithmetic".into(),
        name: "arithmetic".into(),
        imports: vec![],
    };
    let function = Function {
        schema: 1,
        id: "fn_add".into(),
        module: module.id.clone(),
        name: "add".into(),
        params: vec![
            Binding {
                id: "arg_a".into(),
                name: "a".into(),
                ty: ty.clone(),
            },
            Binding {
                id: "arg_b".into(),
                name: "b".into(),
                ty: ty.clone(),
            },
        ],
        result: ty,
        body: vec![Stmt::Return(Expr::Binary {
            op: Op::Add,
            left: Box::new(Expr::Read("arg_a".into())),
            right: Box::new(Expr::Read("arg_b".into())),
        })],
        requires: Vec::new(),
        ensures: Vec::new(),
    };

    let original = Snapshot::accept(Program {
        schema: 1,
        modules: vec![module],
        types: vec![],
        functions: vec![function],
    })?;
    let bytes = original.canonical_json();
    let hash = original.hash().to_owned();
    let original_revision = original.revision("fn_add").expect("function revision");
    let dependencies = original.dependencies("fn_add");

    assert_eq!(original.resolve("arithmetic", "add"), Some("fn_add"));
    assert!(dependencies.contains(&Edge {
        source: "fn_add".into(),
        target: "arg_a".into(),
        kind: EdgeKind::Read,
    }));
    assert!(dependencies.contains(&Edge {
        source: "fn_add".into(),
        target: "arg_b".into(),
        kind: EdgeKind::Read,
    }));

    println!("Verent 0.1.0 semantic kernel demonstration");
    println!("Constructed arithmetic.add(a: u32, b: u32) -> u32");
    println!("Resolved function ID: fn_add");
    println!("Dependencies: {}", serde_json::to_string(&dependencies)?);
    println!("Canonical JSON: {}", std::str::from_utf8(&bytes)?);
    println!("Original snapshot hash: {hash}");
    println!("Original function revision: {original_revision}");

    // Restore an independent immutable snapshot from its portable bytes.
    let restored = Snapshot::from_json(&bytes)?;
    assert_eq!(restored.hash(), hash);
    assert_eq!(restored.canonical_json(), bytes);
    assert_eq!(restored.program(), original.program());
    println!("Round trip reproduced bytes, logical identities and semantic hash.");

    // Edit a detached copy, then validate it to create a new snapshot.
    let mut candidate = restored.program().clone();
    candidate.functions[0].name = "sum".into();
    let renamed = Snapshot::accept(candidate)?;
    let renamed_revision = renamed
        .revision("fn_add")
        .expect("renamed function revision");
    let changed_function = &renamed.program().functions[0];
    let original_function = &original.program().functions[0];

    assert_eq!(renamed.resolve("arithmetic", "add"), None);
    assert_eq!(renamed.resolve("arithmetic", "sum"), Some("fn_add"));
    assert_eq!(changed_function.id, original_function.id);
    assert_eq!(changed_function.params, original_function.params);
    assert_eq!(changed_function.result, original_function.result);
    assert_eq!(changed_function.body, original_function.body);
    assert_eq!(renamed.dependencies("fn_add"), dependencies);
    assert_eq!(renamed.dependents("arg_a"), original.dependents("arg_a"));
    assert_eq!(
        renamed.revision("mod_arithmetic"),
        original.revision("mod_arithmetic")
    );
    assert_ne!(renamed.hash(), hash);
    assert_ne!(renamed_revision, original_revision);

    println!("Change: function fn_add name add -> sum");
    println!("Renamed function revision: {renamed_revision}");
    println!("Renamed snapshot hash: {}", renamed.hash());
    println!(
        "Canonical JSON after rename: {}",
        String::from_utf8(renamed.canonical_json())?
    );
    println!("Logical identity, signature, body, module revision and dependencies preserved.");

    assert_eq!(original.resolve("arithmetic", "add"), Some("fn_add"));
    assert_eq!(original.resolve("arithmetic", "sum"), None);
    assert_eq!(original.hash(), hash);
    assert_eq!(original.canonical_json(), bytes);
    assert_eq!(original.program(), restored.program());
    println!("Original snapshot hash, bytes, identity and lookup remain intact.");
    println!("Acceptance establishes structure, reference resolution and scalar typing only.");
    println!("No execution or arithmetic safety verification has been performed.");
    Ok(())
}
