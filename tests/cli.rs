//! End-to-end smoke checks for the public M1 demonstration and project identity.
use serde_json::{json, Value};
use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(args)
        .output()
        .expect("launch Verent binary")
}

fn line<'a>(stdout: &'a str, prefix: &str) -> &'a str {
    let mut matches = stdout.lines().filter_map(|line| line.strip_prefix(prefix));
    let found = matches
        .next()
        .unwrap_or_else(|| panic!("missing {prefix} in CLI output"));
    assert_eq!(matches.next(), None, "duplicate output for {prefix}");
    found
}

#[test]
fn cli_name_version_help_and_bad_arguments() {
    let version = run(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim_end(),
        "verent 0.1.0"
    );
    let help = run(&["--help"]);
    assert!(help.status.success());
    let help_text = String::from_utf8(help.stdout).unwrap();
    for expected in [
        "Verent 0.1.0",
        "Designed for machines. Readable by humans.",
        "verent demo add",
    ] {
        assert!(help_text.contains(expected));
    }
    for args in [
        vec!["unsupported"],
        vec!["demo"],
        vec!["demo", "wrong"],
        vec!["demo", "add", "extra"],
        vec!["--version", "extra"],
        vec!["--help", "extra"],
    ] {
        let output = run(&args);
        assert!(
            !output.status.success(),
            "accepted invalid arguments: {args:?}"
        );
        assert!(!output.stderr.is_empty());
    }
}

#[test]
fn cli_add_demo_has_expected_semantics_and_reproducible_evidence() {
    let output = run(&["demo", "add"]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let second = run(&["demo", "add"]);
    assert!(second.status.success());
    assert_eq!(
        second.stdout,
        stdout.as_bytes(),
        "demo must reproduce evidence"
    );

    let expected = concat!(
        r#"{"schema":1,"modules":[{"schema":1,"id":"mod_arithmetic","name":"arithmetic","imports":[]}],"types":[],"functions":["#,
        r#"{"schema":1,"id":"fn_add","module":"mod_arithmetic","name":"add","params":["#,
        r#"{"id":"arg_a","name":"a","ty":{"primitive":"u32"}},{"id":"arg_b","name":"b","ty":{"primitive":"u32"}}],"#,
        r#""result":{"primitive":"u32"},"body":[{"return":{"binary":{"op":"add","left":{"read":"arg_a"},"right":{"read":"arg_b"}}}}]}]}"#,
    );
    let original = line(&stdout, "Canonical JSON: ");
    assert_eq!(original, expected);
    let renamed = line(&stdout, "Canonical JSON after rename: ");
    assert_eq!(
        renamed,
        expected.replace(r#""name":"add""#, r#""name":"sum""#)
    );

    let dependencies: Vec<Value> = serde_json::from_str(line(&stdout, "Dependencies: ")).unwrap();
    for expected in [
        json!({"source":"fn_add","target":"mod_arithmetic","kind":"membership"}),
        json!({"source":"fn_add","target":"arg_a","kind":"read"}),
        json!({"source":"fn_add","target":"arg_b","kind":"read"}),
    ] {
        assert!(dependencies.contains(&expected));
    }
    assert_eq!(dependencies.len(), 3);
    assert_eq!(line(&stdout, "Resolved function ID: "), "fn_add");

    let original = verent::Snapshot::from_json(original.as_bytes()).unwrap();
    let renamed = verent::Snapshot::from_json(renamed.as_bytes()).unwrap();
    assert_eq!(original.resolve("arithmetic", "add"), Some("fn_add"));
    assert_eq!(renamed.resolve("arithmetic", "sum"), Some("fn_add"));
    assert_eq!(
        original.revision("mod_arithmetic"),
        renamed.revision("mod_arithmetic")
    );
    assert_eq!(
        original.dependencies("fn_add"),
        renamed.dependencies("fn_add")
    );
    assert_eq!(line(&stdout, "Original snapshot hash: "), original.hash());
    assert_eq!(line(&stdout, "Renamed snapshot hash: "), renamed.hash());
    assert_eq!(
        line(&stdout, "Original function revision: "),
        original.revision("fn_add").unwrap()
    );
    assert_eq!(
        line(&stdout, "Renamed function revision: "),
        renamed.revision("fn_add").unwrap()
    );
    // Independent SHA-256 oracle over the explicit canonical bytes above.
    assert_eq!(
        original.hash(),
        "7411ee1a30f06554a5b47cfd5edf3b433d565398e4fc9e328f973c68ab522093"
    );
    assert_eq!(
        renamed.hash(),
        "9bc9f75c3747a81d60473ca9284d5b7d1ab11058b86cf1e481be7c7abd418ac5"
    );
    assert_eq!(
        original.revision("fn_add"),
        Some("88f582293359c4ef3b2f94ee97789a48c77cefe7ffc26d9286ea6621cec057f9")
    );
    assert_eq!(
        renamed.revision("fn_add"),
        Some("21299dc93a3d6c93b5b61a10c649783e794d22a06f1129118e911a82338dfed1")
    );
    assert_ne!(original.hash(), renamed.hash());
    assert_ne!(original.revision("fn_add"), renamed.revision("fn_add"));
    assert!(stdout.contains("Round trip reproduced bytes, logical identities and semantic hash."));
    assert!(stdout.contains("Original snapshot hash, bytes, identity and lookup remain intact."));
    assert!(stdout.contains("No execution or arithmetic safety verification has been performed."));
}
