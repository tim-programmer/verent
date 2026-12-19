//! Independent M6 CLI tests for `verent demo adc-slice` (§14.4–§14.5, draft §10.1).

use std::process::Command;

const M1_ADD_SNAPSHOT_HASH: &str =
    "7411ee1a30f06554a5b47cfd5edf3b433d565398e4fc9e328f973c68ab522093";

fn run_cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_verent"))
        .args(args)
        .output()
        .expect("launch verent binary")
}

#[test]
fn cli_demo_adc_slice_completes_ten_steps_deterministically() {
    let out_a = run_cli(&["demo", "adc-slice"]);
    let out_b = run_cli(&["demo", "adc-slice"]);

    assert_eq!(
        out_a.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert!(
        out_a.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert_eq!(
        out_a.stdout, out_b.stdout,
        "verent demo adc-slice output must be deterministic"
    );

    let text = String::from_utf8(out_a.stdout).expect("UTF-8 stdout");
    for marker in [
        "fn_adc_to_mv",
        "4095",
        "3300",
        "DISPROVED",
        "VERIFIED",
        "sample_to_mv",
    ] {
        assert!(
            text.contains(marker),
            "demo adc-slice stdout missing expected §10.1 marker `{marker}`:\n{text}"
        );
    }
    let lower = text.to_ascii_lowercase();
    assert!(
        lower.contains("round-trip") || lower.contains("round trip") || lower.contains("restored"),
        "demo adc-slice stdout should mention export/restore round-trip:\n{text}"
    );
}

#[test]
fn cli_demo_add_remains_unchanged() {
    let out = run_cli(&["demo", "add"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let text = String::from_utf8(out.stdout).expect("UTF-8 stdout");
    assert!(text.contains(M1_ADD_SNAPSHOT_HASH));
}
