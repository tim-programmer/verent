//! M2 command-line acceptance tests exercise the built executable and real files.
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use verent::Snapshot;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "verent-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test directory: {e}"),
            }
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(command: &str, paths: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verent"))
        .arg(command)
        .args(paths)
        .output()
        .expect("launch Verent")
}

fn successful(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn failure(output: Output) -> Value {
    assert!(!output.status.success());
    let record: Value =
        serde_json::from_slice(&output.stderr).expect("structured stderr diagnostic");
    for field in ["code", "path", "message"] {
        assert!(
            record[field].as_str().is_some_and(|s| !s.is_empty()),
            "missing diagnostic field: {record}"
        );
    }
    assert!(record["entity"].is_null() || record["entity"].is_string());
    assert!(output.stdout.is_empty(), "no successful result on failure");
    record
}

const ADD_JSON: &[u8] = br#"{"schema":1,"modules":[{"schema":1,"id":"mod_arithmetic","name":"arithmetic","imports":[]}],"types":[],"functions":[{"schema":1,"id":"fn_add","module":"mod_arithmetic","name":"add","params":[{"id":"arg_a","name":"a","ty":{"primitive":"u32"}},{"id":"arg_b","name":"b","ty":{"primitive":"u32"}}],"result":{"primitive":"u32"},"body":[{"return":{"binary":{"op":"add","left":{"read":"arg_a"},"right":{"read":"arg_b"}}}}]}]}"#;

#[test]
fn cli_export_import_inspect_and_rename_reproduce_identity() {
    let scratch = Scratch::new();
    let original = scratch.write("original.json", ADD_JSON);
    let source = scratch.path("out.vrn");
    let manifest = scratch.path("out.manifest.json");
    successful(run("export", &[&original, &source, &manifest]));
    let exported_source = fs::read(&source).unwrap();
    let exported_manifest = fs::read(&manifest).unwrap();
    assert_eq!(exported_source, include_bytes!("../examples/add.vrn"));
    assert!(!exported_manifest.is_empty());
    assert_eq!(successful(run("import", &[&source, &manifest])), ADD_JSON);
    let standalone = successful(run("import", &[&source]));
    assert_eq!(successful(run("import", &[&source])), standalone);
    let parsed = Snapshot::from_json(&standalone).unwrap();
    assert!(parsed.resolve("arithmetic", "add").is_some());
    assert_eq!(parsed.program().functions[0].params.len(), 2);

    let inspected: Value =
        serde_json::from_slice(&successful(run("inspect", &[&original]))).unwrap();
    assert_eq!(
        inspected["program"],
        serde_json::from_slice::<Value>(ADD_JSON).unwrap()
    );
    assert_eq!(
        inspected["hash"],
        "7411ee1a30f06554a5b47cfd5edf3b433d565398e4fc9e328f973c68ab522093"
    );

    let rename = scratch.write(
        "renamed.vrn",
        b"module arithmetic; fn sum(a:u32,b:u32)->u32 {return a+b;}\n",
    );
    let renamed = successful(run("import", &[&rename, &manifest]));
    let expected = String::from_utf8(ADD_JSON.to_vec())
        .unwrap()
        .replace(r#""name":"add""#, r#""name":"sum""#);
    assert_eq!(renamed, expected.as_bytes());
    let renamed_path = scratch.write("renamed.json", &renamed);
    let inspected: Value =
        serde_json::from_slice(&successful(run("inspect", &[&renamed_path]))).unwrap();
    assert_eq!(
        inspected["hash"],
        "9bc9f75c3747a81d60473ca9284d5b7d1ab11058b86cf1e481be7c7abd418ac5"
    );
    assert_eq!(fs::read(&source).unwrap(), exported_source);
    assert_eq!(fs::read(&manifest).unwrap(), exported_manifest);
    assert_eq!(fs::read(&original).unwrap(), ADD_JSON);

    let second_source = scratch.path("second.vrn");
    let second_manifest = scratch.path("second.json");
    successful(run(
        "export",
        &[&original, &second_source, &second_manifest],
    ));
    assert_eq!(fs::read(&second_source).unwrap(), exported_source);
    assert_eq!(fs::read(&second_manifest).unwrap(), exported_manifest);
}

#[test]
fn cli_malformed_source_snapshots_manifest_and_io_errors() {
    let scratch = Scratch::new();
    let malformed_source = scratch.write("malformed.vrn", b"module m; fn f()->u32 {return #;}\n");
    let invalid_utf8 = scratch.write("utf8.vrn", b"\xff");
    let semantic_error = scratch.write("scope.vrn", b"module m; fn f()->u32 {return absent;}\n");
    let source = scratch.write("valid.vrn", include_bytes!("../examples/add.vrn"));
    let bad_manifest = scratch.write("bad-manifest.json", br#"{"schema":2,"entries":[]}"#);
    let bad_json = scratch.write("malformed.json", b"{}{}");
    let snapshot = scratch.write("valid.json", ADD_JSON);
    let mut invalid: Value = serde_json::from_slice(ADD_JSON).unwrap();
    invalid["functions"][0]["result"] = json!({"primitive":"bool"});
    let invalid_snapshot = scratch.write("illtyped.json", &serde_json::to_vec(&invalid).unwrap());
    let missing = scratch.path("missing");
    for args in [
        vec![malformed_source.as_path()],
        vec![invalid_utf8.as_path()],
        vec![semantic_error.as_path()],
        vec![source.as_path(), bad_manifest.as_path()],
        vec![missing.as_path()],
        vec![source.as_path(), missing.as_path()],
    ] {
        failure(run("import", &args));
    }
    for path in [&bad_json, &invalid_snapshot, &missing] {
        failure(run("inspect", &[path]));
        failure(run(
            "export",
            &[
                path,
                &scratch.path("unexpected.vrn"),
                &scratch.path("unexpected.json"),
            ],
        ));
    }
    assert!(!scratch.path("unexpected.vrn").exists());
    assert!(!scratch.path("unexpected.json").exists());
    let missing_parent = scratch.path("missing-dir").join("out.vrn");
    failure(run(
        "export",
        &[&snapshot, &missing_parent, &scratch.path("unused.json")],
    ));
    assert!(!missing_parent.exists());
}

#[test]
fn cli_export_refuses_to_overwrite_either_destination() {
    let scratch = Scratch::new();
    let snapshot = scratch.write("snapshot.json", ADD_JSON);
    let existing_source = scratch.write("existing.vrn", b"keep original source");
    let existing_manifest = scratch.write("existing.json", b"keep original manifest");
    failure(run(
        "export",
        &[&snapshot, &existing_source, &scratch.path("new.json")],
    ));
    failure(run(
        "export",
        &[&snapshot, &scratch.path("new.vrn"), &existing_manifest],
    ));
    failure(run(
        "export",
        &[&snapshot, &existing_source, &existing_manifest],
    ));
    assert_eq!(fs::read(&existing_source).unwrap(), b"keep original source");
    assert_eq!(
        fs::read(&existing_manifest).unwrap(),
        b"keep original manifest"
    );
    // An existing input file also cannot be used as either output.
    failure(run(
        "export",
        &[&snapshot, &scratch.path("another.vrn"), &snapshot],
    ));
    assert_eq!(fs::read(&snapshot).unwrap(), ADD_JSON);
    let same = scratch.path("same-output");
    failure(run("export", &[&snapshot, &same, &same]));
}

#[test]
fn cli_help_lists_m2_commands_and_missing_arguments_fail() {
    let help = successful(
        Command::new(env!("CARGO_BIN_EXE_verent"))
            .arg("--help")
            .output()
            .unwrap(),
    );
    let help = String::from_utf8(help).unwrap();
    for command in ["verent import", "verent export", "verent inspect"] {
        assert!(help.contains(command), "help lacks {command}");
    }
    for command in ["import", "export", "inspect"] {
        // CLI argument errors need a nonzero status; §10 explicitly requires
        // structured diagnostics for input and I/O failures.
        assert!(!run(command, &[]).status.success());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn cli_import_reports_buffered_stdout_flush_failure() {
    // A small compact import generally fits the stdio buffer. /dev/full
    // forces ENOSPC when the buffer actually flushes.
    let scratch = Scratch::new();
    let source = scratch.write("add.vrn", include_bytes!("../examples/add.vrn"));
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("Linux /dev/full");
    let output = Command::new(env!("CARGO_BIN_EXE_verent"))
        .arg("import")
        .arg(source)
        .stdout(std::process::Stdio::from(full))
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    let err = failure(output);
    assert_eq!(err["code"], "io");
    assert_eq!(err["path"], "/stdout");
}
