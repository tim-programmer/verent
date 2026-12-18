#[path = "../examples/add/demo.rs"]
mod demo;

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use verent::{
    export_source, import_source, Diagnostic, Snapshot, MAX_JSON_BYTES, MAX_MANIFEST_BYTES,
    MAX_SOURCE_BYTES,
};

fn help() {
    println!("Verent {}", env!("CARGO_PKG_VERSION"));
    println!("Designed for machines. Readable by humans.");
    println!();
    println!("Usage:");
    println!("  verent demo add  Demonstrate the scalar semantic kernel");
    println!("  verent import SOURCE.vrn [MANIFEST.json]");
    println!("  verent export SNAPSHOT.json SOURCE.vrn MANIFEST.json");
    println!("  verent inspect SNAPSHOT.json");
    println!("  verent --version");
    println!("  verent --help");
}

fn diagnostic(code: &str, path: impl AsRef<Path>, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        path: path.as_ref().to_string_lossy().into_owned(),
        message: message.into(),
        entity: None,
    }
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>, Diagnostic> {
    let file = File::open(path).map_err(|err| diagnostic("io", path, err.to_string()))?;
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| diagnostic("io", path, err.to_string()))?;
    if bytes.len() > limit {
        return Err(diagnostic(
            "resource_limit",
            path,
            format!("input exceeds {limit} bytes"),
        ));
    }
    Ok(bytes)
}

fn read_snapshot(path: &Path) -> Result<Snapshot, Diagnostic> {
    Snapshot::from_json(&read(path, MAX_JSON_BYTES)?)
}

fn import(path: &Path, manifest: Option<&Path>) -> Result<(), Diagnostic> {
    let bytes = read(path, MAX_SOURCE_BYTES)?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|err| diagnostic("decode", path, format!("source is not UTF-8: {err}")))?;
    let manifest = manifest
        .map(|path| read(path, MAX_MANIFEST_BYTES))
        .transpose()?;
    let snapshot = import_source(source, manifest.as_deref())?;
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&snapshot.canonical_json())
        .and_then(|()| stdout.flush())
        .map_err(|err| diagnostic("io", "/stdout", err.to_string()))
}

fn create(path: &Path) -> Result<File, Diagnostic> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| diagnostic("io", path, err.to_string()))
}

fn write(path: &Path, file: &mut File, bytes: &[u8]) -> Result<(), Diagnostic> {
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|err| diagnostic("io", path, err.to_string()))
}

fn export(snapshot: &Path, source: &Path, manifest: &Path) -> Result<(), Diagnostic> {
    let (text, identities) = export_source(&read_snapshot(snapshot)?)?;
    // Reserve both destinations atomically one at a time, never opening an
    // existing file for writing. If the second reservation fails, roll back
    // the newly created source before returning.
    let mut source_file = create(source)?;
    let mut manifest_file = match create(manifest) {
        Ok(file) => file,
        Err(err) => {
            drop(source_file);
            return Err(cleanup(source, err));
        }
    };
    let outcome = write(source, &mut source_file, text.as_bytes())
        .and_then(|()| write(manifest, &mut manifest_file, &identities));
    drop(source_file);
    drop(manifest_file);
    outcome.map_err(|err| cleanup(manifest, cleanup(source, err)))
}

fn cleanup(path: &Path, mut error: Diagnostic) -> Diagnostic {
    if let Err(cleanup) = fs::remove_file(path) {
        error.message.push_str(&format!(
            "; failed to remove newly created {}: {cleanup}",
            path.display()
        ));
    }
    error
}

fn inspect(path: &Path) -> Result<(), Diagnostic> {
    let snapshot = read_snapshot(path)?;
    #[derive(serde::Serialize)]
    struct Inspection<'a> {
        hash: &'a str,
        program: &'a verent::Program,
    }
    let value = Inspection {
        hash: snapshot.hash(),
        program: snapshot.program(),
    };
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value)
        .map_err(|err| diagnostic("io", "/stdout", err.to_string()))?;
    writeln!(stdout)
        .and_then(|()| stdout.flush())
        .map_err(|err| diagnostic("io", "/stdout", err.to_string()))
}

fn run(args: &[OsString]) -> Result<(), Diagnostic> {
    match args {
        [] => help(),
        [flag] if flag == "--help" => help(),
        [flag] if flag == "--version" => println!("verent {}", env!("CARGO_PKG_VERSION")),
        [command, example] if command == "demo" && example == "add" => {
            demo::run().map_err(|err| diagnostic("demo", "/", err.to_string()))?;
        }
        [command, source] if command == "import" => import(Path::new(source), None)?,
        [command, source, manifest] if command == "import" => {
            import(Path::new(source), Some(Path::new(manifest)))?
        }
        [command, snapshot, source, manifest] if command == "export" => {
            export(Path::new(snapshot), Path::new(source), Path::new(manifest))?
        }
        [command, snapshot] if command == "inspect" => inspect(Path::new(snapshot))?,
        _ => {
            return Err(diagnostic(
                "usage",
                "/",
                "Unknown arguments. Run verent --help for usage.",
            ))
        }
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            let mut stderr = io::stderr().lock();
            let _ = serde_json::to_writer(&mut stderr, &error);
            let _ = writeln!(stderr);
            std::process::ExitCode::FAILURE
        }
    }
}
