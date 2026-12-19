//! Command-line parsing for `verent run`.
//!
//! Setup failures (malformed invocation, unresolved names, argument count or
//! spelling errors) are diagnostics. Values that are well spelled but outside
//! their primitive domain or refinement are forwarded to the evaluator, which
//! reports them as `invalid_value` or `refinement` faults.
use std::ffi::OsString;
use verent::{Diagnostic, Function, Primitive, Snapshot, TypeRef, Value};

pub const DEFAULT_STEPS: u64 = 100_000;

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation<'a> {
    pub module: &'a str,
    pub function: &'a str,
    pub steps: u64,
    pub args: &'a [OsString],
}

fn diagnostic(code: &str, path: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        path: path.into(),
        message: message.into(),
        entity: None,
    }
}

fn text<'a>(value: &'a OsString, path: &str) -> Result<&'a str, Diagnostic> {
    value
        .to_str()
        .ok_or_else(|| diagnostic("decode", path, "argument is not UTF-8"))
}

/// Parse `MODULE.FUNCTION [--steps N] [ARG ...]`. The optional step flag is
/// recognized only directly after the qualified name.
pub fn parse_invocation(args: &[OsString]) -> Result<Invocation<'_>, Diagnostic> {
    let (target, rest) = args
        .split_first()
        .ok_or_else(|| diagnostic("usage", "/run/function", "missing MODULE.FUNCTION"))?;
    let target = text(target, "/run/function")?;
    let (module, function) = target
        .split_once('.')
        .filter(|(module, function)| {
            !module.is_empty() && !function.is_empty() && !function.contains('.')
        })
        .ok_or_else(|| {
            diagnostic(
                "usage",
                "/run/function",
                "expected a qualified name of the form MODULE.FUNCTION",
            )
        })?;
    let (steps, args) = match rest {
        [flag, value, args @ ..] if flag == "--steps" => {
            (parse_steps(text(value, "/run/steps")?)?, args)
        }
        [flag] if flag == "--steps" => {
            return Err(diagnostic(
                "usage",
                "/run/steps",
                "--steps requires a value",
            ))
        }
        args => (DEFAULT_STEPS, args),
    };
    Ok(Invocation {
        module,
        function,
        steps,
        args,
    })
}

/// Canonical unsigned decimal. Requests above the evaluator maximum are
/// accepted and capped by `execute`.
pub fn parse_steps(text: &str) -> Result<u64, Diagnostic> {
    if !canonical_decimal(text) || text.starts_with('-') {
        return Err(diagnostic(
            "usage",
            "/run/steps",
            "step budget must be a canonical unsigned decimal",
        ));
    }
    text.parse()
        .map_err(|_| diagnostic("usage", "/run/steps", "step budget exceeds the u64 range"))
}

fn canonical_decimal(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    match digits.as_bytes() {
        [b'0'] => text == "0",
        [first, rest @ ..] => (b'1'..=b'9').contains(first) && rest.iter().all(u8::is_ascii_digit),
        [] => false,
    }
}

/// Parse one argument according to the underlying primitive of its parameter.
pub fn parse_argument(text: &str, ty: Primitive, path: &str) -> Result<Value, Diagnostic> {
    let invalid = |expected: &str| {
        diagnostic(
            "invalid_literal",
            path,
            format!("expected {expected} argument, found {text:?}"),
        )
    };
    match ty {
        Primitive::Bool => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(invalid("true or false")),
        },
        Primitive::Unit if text == "()" => Ok(Value::Unit),
        Primitive::Unit => Err(invalid("()")),
        _ if canonical_decimal(text) => {
            // Canonical decimals beyond i128 saturate to i128::MIN or i128::MAX.
            // Both lie outside every supported <= 64-bit integer primitive, so
            // `execute` rejects them with an `invalid_value` fault.
            let value = text.parse::<i128>().unwrap_or(if text.starts_with('-') {
                i128::MIN
            } else {
                i128::MAX
            });
            Ok(Value::Int { ty, value })
        }
        _ => Err(invalid("a canonical unsuffixed decimal")),
    }
}

fn primitive(snapshot: &Snapshot, ty: &TypeRef) -> Primitive {
    match ty {
        TypeRef::Primitive(primitive) => *primitive,
        TypeRef::Named(id) => {
            let types = &snapshot.program().types;
            let index = types
                .binary_search_by(|ty| ty.id.as_str().cmp(id))
                .expect("validated type reference");
            types[index].repr
        }
    }
}

/// Resolve the qualified name to a function of the snapshot.
pub fn resolve<'a>(
    snapshot: &'a Snapshot,
    module: &str,
    function: &str,
) -> Result<&'a Function, Diagnostic> {
    let functions = &snapshot.program().functions;
    snapshot
        .resolve(module, function)
        .and_then(|id| {
            functions
                .binary_search_by(|function| function.id.as_str().cmp(id))
                .ok()
        })
        .map(|index| &functions[index])
        .ok_or_else(|| {
            diagnostic(
                "unknown_reference",
                "/run/function",
                format!("no function {module}.{function} in snapshot"),
            )
        })
}

/// Parse all arguments against the function signature.
pub fn arguments(
    snapshot: &Snapshot,
    function: &Function,
    args: &[OsString],
) -> Result<Vec<Value>, Diagnostic> {
    if args.len() != function.params.len() {
        return Err(Diagnostic {
            entity: Some(function.id.clone()),
            ..diagnostic(
                "arity",
                "/run/args",
                format!(
                    "expected {} arguments, found {}",
                    function.params.len(),
                    args.len()
                ),
            )
        });
    }
    function
        .params
        .iter()
        .zip(args)
        .enumerate()
        .map(|(index, (param, arg))| {
            let path = format!("/run/args/{index}");
            parse_argument(text(arg, &path)?, primitive(snapshot, &param.ty), &path)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use verent::import_source;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn int(ty: Primitive, value: i128) -> Value {
        Value::Int { ty, value }
    }

    #[test]
    fn invocation_defaults_and_step_flag() {
        let args = os(&["m.f", "1", "2"]);
        let parsed = parse_invocation(&args).unwrap();
        assert_eq!((parsed.module, parsed.function), ("m", "f"));
        assert_eq!(parsed.steps, DEFAULT_STEPS);
        assert_eq!(parsed.args, &args[1..]);

        let args = os(&["m.f", "--steps", "8", "4095"]);
        let parsed = parse_invocation(&args).unwrap();
        assert_eq!(parsed.steps, 8);
        assert_eq!(parsed.args, &args[3..]);

        // Above the evaluator cap is accepted here and capped by execute.
        let args = os(&["m.f", "--steps", "18446744073709551615"]);
        assert_eq!(parse_invocation(&args).unwrap().steps, u64::MAX);
    }

    #[test]
    fn step_flag_after_arguments_is_an_argument() {
        let args = os(&["m.f", "1", "--steps", "8"]);
        let parsed = parse_invocation(&args).unwrap();
        assert_eq!(parsed.steps, DEFAULT_STEPS);
        assert_eq!(parsed.args.len(), 3);
    }

    #[test]
    fn malformed_invocations_are_usage_diagnostics() {
        for args in [
            vec![],
            vec!["f"],
            vec![".f"],
            vec!["m."],
            vec!["m.f.g"],
            vec!["m.f", "--steps"],
            vec!["m.f", "--steps", "-1"],
            vec!["m.f", "--steps", "+1"],
            vec!["m.f", "--steps", "01"],
            vec!["m.f", "--steps", ""],
            vec!["m.f", "--steps", "1_000"],
            vec!["m.f", "--steps", "18446744073709551616"],
        ] {
            let error = parse_invocation(&os(&args)).unwrap_err();
            assert_eq!(error.code, "usage", "{args:?}");
        }
    }

    #[test]
    fn steps_accept_canonical_unsigned_decimals() {
        assert_eq!(parse_steps("0").unwrap(), 0);
        assert_eq!(parse_steps("1000000").unwrap(), 1_000_000);
        assert_eq!(parse_steps("1000001").unwrap(), 1_000_001);
        for bad in ["-0", "00", " 1", "1 ", "1e3", "0x10"] {
            assert!(parse_steps(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn integer_arguments_use_canonical_spelling() {
        let p = "/run/args/0";
        assert_eq!(
            parse_argument("0", Primitive::U8, p).unwrap(),
            int(Primitive::U8, 0)
        );
        assert_eq!(
            parse_argument("4095", Primitive::U16, p).unwrap(),
            int(Primitive::U16, 4095)
        );
        assert_eq!(
            parse_argument("-128", Primitive::I8, p).unwrap(),
            int(Primitive::I8, -128)
        );
        // Out-of-domain values are well spelled; the evaluator rejects them.
        assert_eq!(
            parse_argument("256", Primitive::U8, p).unwrap(),
            int(Primitive::U8, 256)
        );
        assert_eq!(
            parse_argument("-1", Primitive::U8, p).unwrap(),
            int(Primitive::U8, -1)
        );
        // Canonical integers beyond the i128 carrier saturate to out-of-range
        // sentinel values so the evaluator faults with `invalid_value`.
        assert_eq!(
            parse_argument("170141183460469231731687303715884105728", Primitive::U64, p).unwrap(),
            int(Primitive::U64, i128::MAX)
        );
        assert_eq!(
            parse_argument("340282366920938463463374607431768211456", Primitive::U64, p).unwrap(),
            int(Primitive::U64, i128::MAX)
        );
        assert_eq!(
            parse_argument(
                "-170141183460469231731687303715884105729",
                Primitive::I64,
                p
            )
            .unwrap(),
            int(Primitive::I64, i128::MIN)
        );
        assert_eq!(
            parse_argument(
                "-340282366920938463463374607431768211456",
                Primitive::I64,
                p
            )
            .unwrap(),
            int(Primitive::I64, i128::MIN)
        );
        for bad in [
            "", "-", "-0", "+1", "01", "1u8", "1.0", " 1", "true", "()", "0x1",
        ] {
            let error = parse_argument(bad, Primitive::U64, p).unwrap_err();
            assert_eq!(error.code, "invalid_literal", "{bad}");
            assert_eq!(error.path, p);
        }
    }

    #[test]
    fn bool_and_unit_arguments() {
        let p = "/run/args/1";
        assert_eq!(
            parse_argument("true", Primitive::Bool, p).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            parse_argument("false", Primitive::Bool, p).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(
            parse_argument("()", Primitive::Unit, p).unwrap(),
            Value::Unit
        );
        for (bad, ty) in [
            ("True", Primitive::Bool),
            ("1", Primitive::Bool),
            ("( )", Primitive::Unit),
            ("unit", Primitive::Unit),
            ("0", Primitive::Unit),
        ] {
            assert_eq!(
                parse_argument(bad, ty, p).unwrap_err().code,
                "invalid_literal"
            );
        }
    }

    #[test]
    fn arguments_follow_signature_including_refined_types() {
        let snapshot = import_source(
            "module m; type Small = u16 where value <= 9; \
             fn f(a: Small, b: bool, c: unit) -> u16 { return a; }",
            None,
        )
        .unwrap();
        let function = resolve(&snapshot, "m", "f").unwrap();
        let values = arguments(&snapshot, function, &os(&["10", "true", "()"])).unwrap();
        assert_eq!(
            values,
            vec![int(Primitive::U16, 10), Value::Bool(true), Value::Unit]
        );
        let error = arguments(&snapshot, function, &os(&["1", "1", "()"])).unwrap_err();
        assert_eq!(
            (error.code.as_str(), error.path.as_str()),
            ("invalid_literal", "/run/args/1")
        );
        let error = arguments(&snapshot, function, &os(&["1"])).unwrap_err();
        assert_eq!(error.code, "arity");
        assert_eq!(error.entity.as_deref(), Some(function.id.as_str()));
    }

    #[test]
    fn resolution_requires_a_function() {
        let snapshot =
            import_source("module m; type T = u8; fn f() -> unit { return (); }", None).unwrap();
        assert!(resolve(&snapshot, "m", "f").is_ok());
        for (module, name) in [("m", "T"), ("m", "g"), ("n", "f")] {
            let error = resolve(&snapshot, module, name).unwrap_err();
            assert_eq!(error.code, "unknown_reference");
        }
    }
}
