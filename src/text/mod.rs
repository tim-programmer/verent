//! Human-readable source and identity manifest for schema 1.
mod identity;
mod parser;
mod render;
mod resolve;

use crate::{ContractSummary, Diagnostic, Function, Pred, Primitive, Snapshot, Stmt};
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

pub(crate) fn render_entity_vrn(snapshot: &Snapshot, entity_id: &str) -> Option<String> {
    render::render_entity(snapshot, entity_id)
}

pub(crate) fn render_contract_summary_vrn(
    snapshot: &Snapshot,
    summary: &ContractSummary,
) -> String {
    render::render_contract_summary(snapshot, summary)
}

pub(crate) fn parse_function_body_vrn(
    snapshot: &Snapshot,
    function_id: &str,
    body_vrn: &str,
) -> Result<Vec<Stmt>, Diagnostic> {
    if body_vrn.len() > MAX_SOURCE_BYTES {
        return Err(limit("source exceeds 128 MiB"));
    }
    let function = find_function_for_vrn(snapshot, function_id)?;
    let (raw_lets, raw_result) = parser::parse_body(body_vrn)?;
    resolve::resolve_body(snapshot, function, raw_lets, raw_result)
}

pub(crate) fn parse_function_contracts_vrn(
    snapshot: &Snapshot,
    function_id: &str,
    requires_vrn: &[String],
    ensures_vrn: &[String],
) -> Result<(Vec<Pred>, Vec<Pred>), Diagnostic> {
    let function = find_function_for_vrn(snapshot, function_id)?;
    let mut raw_requires = Vec::with_capacity(requires_vrn.len());
    for clause in requires_vrn {
        if clause.len() > MAX_SOURCE_BYTES {
            return Err(limit("source exceeds 128 MiB"));
        }
        raw_requires.push(parser::parse_pred_only(clause, false)?);
    }
    let mut raw_ensures = Vec::with_capacity(ensures_vrn.len());
    for clause in ensures_vrn {
        if clause.len() > MAX_SOURCE_BYTES {
            return Err(limit("source exceeds 128 MiB"));
        }
        raw_ensures.push(parser::parse_pred_only(clause, true)?);
    }
    resolve::resolve_contracts(snapshot, function, raw_requires, raw_ensures)
}

fn find_function_for_vrn<'a>(
    snapshot: &'a Snapshot,
    function_id: &str,
) -> Result<&'a Function, Diagnostic> {
    let program = snapshot.program();
    if let Ok(idx) = program
        .functions
        .binary_search_by(|f| f.id.as_str().cmp(function_id))
    {
        return Ok(&program.functions[idx]);
    }
    if program
        .modules
        .binary_search_by(|m| m.id.as_str().cmp(function_id))
        .is_ok()
        || program
            .types
            .binary_search_by(|t| t.id.as_str().cmp(function_id))
            .is_ok()
    {
        return Err(Diagnostic::new(
            "wrong_kind",
            "/entity",
            format!("entity {function_id} must be a function"),
            Some(function_id),
        ));
    }
    Err(Diagnostic::new(
        "unknown_reference",
        "/entity",
        format!("unknown entity ID {function_id}"),
        Some(function_id),
    ))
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
                | "record"
                | "array"
                | "enum"
                | "match"
                | "for"
                | "in"
                | "acc"
                | "invariant"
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

    #[test]
    fn parse_body_and_contracts_vrn_reuse_snapshot_ids() {
        let snap = import_source(
            "module metrology;
type Adc12 = u16 where 0 <= value <= 4095;
fn helper(x: u32) -> u32 { return x; }
fn adc_to_mv(sample: Adc12) -> u32 { return 0u32; }",
            None,
        )
        .unwrap();
        let fn_id = snap.resolve("metrology", "adc_to_mv").unwrap();
        let body = parse_function_body_vrn(
            &snap,
            fn_id,
            "let scaled: u32 = widen<u32>(sample) * 3300u32; return helper(scaled) / 4095u32;",
        )
        .unwrap();
        assert_eq!(body.len(), 2);

        let braced = parse_function_body_vrn(&snap, fn_id, "{ return 123u32; }").unwrap();
        assert_eq!(braced.len(), 1);

        let (reqs, enss) = parse_function_contracts_vrn(
            &snap,
            fn_id,
            &["sample >= 0".into()],
            &[
                "result <= 3300".into(),
                "sample == 0 ==> result == 0".into(),
            ],
        )
        .unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(enss.len(), 2);

        // `result` in requires is rejected
        assert_eq!(
            parse_function_contracts_vrn(&snap, fn_id, &["result == 0".into()], &[])
                .unwrap_err()
                .code,
            "out_of_scope"
        );

        let rendered = render_entity_vrn(&snap, fn_id).unwrap();
        assert!(rendered.starts_with("fn adc_to_mv(sample: Adc12) -> u32"));
    }

    #[test]
    fn l1_syntax_escaping_and_byte_for_byte_round_trip() {
        let src = "module defs;
type Header = record { magic: u16, version: u8, length: u16 };
type Window = array<u16, 4>;
type PacketResult = enum { Ok(u16), Err(u8) };

module user;
import defs;

fn make_hdr(m: u16) -> defs.Header {
    return defs.Header { magic: m, version: 1u8, length: 16u16 };
}

fn sum_and_match(win: defs.Window, res: defs.PacketResult, flag: bool) -> u32 {
    let hdr: defs.Header = if (defs.Header { magic: 1u16, version: 2u8, length: 3u16 } == make_hdr(1u16)) {
        make_hdr(10u16)
    } else {
        make_hdr(20u16)
    };
    let bonus: u16 = match res {
        Ok(v) => v,
        Err(e: u8) => widen<u16>(e)
    };
    for i: u32 in 0..4 acc total: u32 = 0 invariant total <= 262140 {
        total + widen<u32>(win[i])
    }
    return total + widen<u32>(hdr.magic) + widen<u32>(bonus);
}

fn escaped(`record`: u8, `array`: u8, `enum`: u8, `match`: u8, `for`: u8, `in`: u8, `acc`: u8, `invariant`: u8) -> u8 {
    return `record` + `array` + `enum` + `match` + `for` + `in` + `acc` + `invariant`;
}";
        let snap = import_source(src, None).unwrap();
        assert_eq!(snap.program().schema, 4);
        let (exported, manifest) = export_source(&snap).unwrap();
        let reimported = import_source(&exported, Some(&manifest)).unwrap();
        assert_eq!(snap.canonical_json(), reimported.canonical_json());
        assert_eq!(snap.hash(), reimported.hash());
        let (exported2, manifest2) = export_source(&reimported).unwrap();
        assert_eq!(exported, exported2);
        assert_eq!(manifest, manifest2);

        // Unmanifested re-import preserves canonical program JSON and hashes
        let unmanifested = import_source(&exported, None).unwrap();
        let (exported3, _) = export_source(&unmanifested).unwrap();
        assert_eq!(exported, exported3);

        // Unescaped new keywords rejected
        assert!(import_source("module record; fn f() -> unit { return (); }", None).is_err());
        assert!(import_source("module match; fn f() -> unit { return (); }", None).is_err());
    }
}
