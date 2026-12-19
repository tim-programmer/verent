//! Human-readable source and identity manifest for schema 1.
mod identity;
mod parser;
mod render;
mod resolve;

use crate::{Diagnostic, Primitive, Snapshot};
use std::fmt::Write;

/// Accommodates the expansion from short IDs to qualified names in source.
pub const MAX_SOURCE_BYTES: usize = 128 * 1024 * 1024;
/// Accommodates the additional identity records for local bindings.
pub const MAX_MANIFEST_BYTES: usize = 32 * 1024 * 1024;

pub fn import_source(source: &str, manifest: Option<&[u8]>) -> Result<Snapshot, Diagnostic> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(limit("source exceeds 128 MiB"));
    }
    let raw = parser::parse(source)?;
    let identities = identity::allocate(&raw, manifest)?;
    Snapshot::accept(resolve::resolve(raw, identities)?)
}

pub fn export_source(snapshot: &Snapshot) -> Result<(String, Vec<u8>), Diagnostic> {
    let source = render::render(snapshot);
    let manifest = identity::export(snapshot)?;
    if source.len() > MAX_SOURCE_BYTES || manifest.len() > MAX_MANIFEST_BYTES {
        return Err(limit("source or manifest exceeds the export byte limit"));
    }
    Ok((source, manifest))
}

fn limit(message: &str) -> Diagnostic {
    Diagnostic::new("resource_limit", "/", message, None)
}

fn primitive(name: &str) -> Option<Primitive> {
    Some(match name {
        "u8" => Primitive::U8,
        "u16" => Primitive::U16,
        "u32" => Primitive::U32,
        "u64" => Primitive::U64,
        "i8" => Primitive::I8,
        "i16" => Primitive::I16,
        "i32" => Primitive::I32,
        "i64" => Primitive::I64,
        "bool" => Primitive::Bool,
        "unit" => Primitive::Unit,
        _ => return None,
    })
}

fn primitive_name(value: Primitive) -> &'static str {
    match value {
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

fn reserved(name: &str) -> bool {
    primitive(name).is_some()
        || matches!(
            name,
            "module"
                | "import"
                | "type"
                | "fn"
                | "let"
                | "return"
                | "true"
                | "false"
                | "if"
                | "else"
                | "where"
                | "widen"
                | "convert"
                | "requires"
                | "ensures"
        )
}

fn display_name(out: &mut String, name: &str) {
    if reserved(name) {
        write!(out, "`{name}`").expect("string writes cannot fail");
    } else {
        out.push_str(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Expr, Op, Stmt};

    #[test]
    fn precedence_and_nested_context_inference() {
        let snapshot = import_source(
            "module math; fn f(a: i32) -> bool { return (1 + (2 * a)) == (3 + 4); }",
            None,
        )
        .unwrap();
        let Stmt::Return(Expr::Binary {
            op: Op::Eq,
            left,
            right,
        }) = &snapshot.program().functions[0].body[0]
        else {
            panic!("expected equality");
        };
        assert!(matches!(left.as_ref(), Expr::Binary { op: Op::Add, .. }));
        let Expr::Binary {
            op: Op::Add,
            left,
            right,
        } = right.as_ref()
        else {
            panic!("expected addition");
        };
        assert_eq!(
            left.as_ref(),
            &Expr::Int {
                ty: Primitive::I32,
                value: "3".into()
            }
        );
        assert_eq!(
            right.as_ref(),
            &Expr::Int {
                ty: Primitive::I32,
                value: "4".into()
            }
        );
        assert!(import_source("module m; fn f() -> bool { return (1 + 2) == 3; }", None).is_err());
    }

    #[test]
    fn source_nesting_limits_and_round_trip() {
        let grouped = format!("{}1 + 2{}", "(".repeat(64), ")".repeat(64));
        let snapshot = import_source(
            &format!("module m; fn f() -> u32 {{ return {grouped}; }}"),
            None,
        );
        assert!(snapshot.is_ok());
        let grouped = format!("{}1{}", "(".repeat(65), ")".repeat(65));
        assert!(import_source(
            &format!("module m; fn f() -> u32 {{ return {grouped}; }}"),
            None
        )
        .is_err());

        for expr in [
            format!("{}x{}", "id(".repeat(31), ")".repeat(31)),
            format!("{}x{}", "1 + (".repeat(31), ")".repeat(31)),
        ] {
            let source = format!("module m; fn id(a: u32) -> u32 {{ return a; }} fn f(x: u32) -> u32 {{ return {expr}; }}");
            let before = import_source(&source, None).unwrap();
            let (text, manifest) = export_source(&before).unwrap();
            let after = import_source(&text, Some(&manifest)).unwrap();
            assert_eq!(before.canonical_json(), after.canonical_json());
        }

        let bad = format!(
            "module m; fn f() -> u32 {{ return 1{}; }}",
            "+1".repeat(50_000)
        );
        assert!(import_source(&bad, None).is_err());
    }

    #[test]
    fn reject_deep_malformed_source_without_panicking() {
        let bad = format!(
            "module m; fn f() -> u32 {{ return {}1; }}",
            "(".repeat(50_000)
        );
        assert!(import_source(&bad, None).is_err());
        let bad = format!(
            "module m; fn f() -> u32 {{ return {}1; }}",
            "f(".repeat(50_000)
        );
        assert!(import_source(&bad, None).is_err());
    }

    #[test]
    fn manifest_rename_can_reconcile_owned_bindings() {
        let original = import_source(
            "module m; fn f(a: u32) -> u32 { let b: u32 = a; return b; }",
            None,
        )
        .unwrap();
        let (_, manifest) = export_source(&original).unwrap();
        let renamed = import_source(
            "module n; fn g(p: u32) -> u32 { let q: u32 = p; return q; }",
            Some(&manifest),
        )
        .unwrap();
        let mut expected = original.program().clone();
        expected.modules[0].name = "n".into();
        let function = &mut expected.functions[0];
        function.name = "g".into();
        function.params[0].name = "p".into();
        let Stmt::Let { binding, .. } = &mut function.body[0] else {
            panic!("let")
        };
        binding.name = "q".into();
        assert_eq!(renamed.program(), &expected);
    }

    #[test]
    fn contracts_syntax_precedence_escaping_and_round_trip() {
        let src = "module metrology;
type Adc12 = u16 where 0 <= value <= 4095;
fn adc_to_mv(sample: Adc12) -> u32
    requires sample >= 0 && sample <= 4095
    ensures result <= 3300
    ensures sample == 0 ==> result == 0
    ensures !(sample != 4095) ==> result == 3300
{
    return (widen<u32>(sample) * 3300u32) / 4095u32;
}";
        let snap = import_source(src, None).unwrap();
        assert_eq!(snap.program().schema, 3);
        let (exported, manifest) = export_source(&snap).unwrap();
        let reimported = import_source(&exported, Some(&manifest)).unwrap();
        assert_eq!(snap.canonical_json(), reimported.canonical_json());
        let (exported2, _) = export_source(&reimported).unwrap();
        assert_eq!(exported, exported2);

        // Implication is right-associative
        let imp = import_source(
            "module m; fn f(a: bool, b: bool, c: bool) -> bool
                requires a ==> b ==> c
            { return a; }",
            None,
        )
        .unwrap();
        let crate::Pred::Implies { left, right } = &imp.program().functions[0].requires[0] else {
            panic!("expected implies");
        };
        assert!(matches!(left.as_ref(), crate::Pred::Param(_)));
        assert!(matches!(right.as_ref(), crate::Pred::Implies { .. }));

        // `requires` and `ensures` must be backtick-escaped when used as identifiers;
        // `result` is contextual in `ensures` and can be used as a param in `requires`.
        assert!(import_source("module requires; fn f() -> unit { return (); }", None).is_err());
        assert!(import_source("module ensures; fn f() -> unit { return (); }", None).is_err());
        let escaped = import_source(
            "module `requires`;
fn `ensures`(result: u8, `requires`: u8) -> u8
    requires result > 0 && `requires` == 1
    ensures result == `result`
{
    return result;
}",
            None,
        )
        .unwrap();
        let (exp, man) = export_source(&escaped).unwrap();
        assert!(exp.contains("ensures result == `result`"));
        let re = import_source(&exp, Some(&man)).unwrap();
        assert_eq!(escaped.canonical_json(), re.canonical_json());

        // `requires` after `ensures` is rejected
        assert!(import_source(
            "module m; fn f(x: u8) -> u8 ensures result == x requires x > 0 { return x; }",
            None
        )
        .is_err());

        // Chained comparisons in predicates require parens
        assert!(import_source(
            "module m; fn f(x: u8) -> u8 requires 0 <= x <= 10 { return x; }",
            None
        )
        .is_err());
    }
}
