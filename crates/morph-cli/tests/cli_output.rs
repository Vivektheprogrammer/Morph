//! Regression tests for CLI output handling.
//!
//! `morph.exe` is built as a `windows` subsystem binary so that double-clicking
//! it does not flash a console window. The side effect was that every message
//! went to `CONOUT$`, which does not exist when stdout is redirected, so
//! `morph status > out.txt` produced an empty file. These tests assert that
//! piped/redirected stdout and stderr still receive the text.

use std::process::Command;

fn morph() -> Command {
    Command::new(env!("CARGO_BIN_EXE_morph"))
}

#[test]
fn status_writes_to_redirected_stdout() {
    let output = morph().arg("status").output().expect("failed to run morph");

    assert!(
        output.status.success(),
        "status exited with {:?}; stderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.trim().is_empty(),
        "status produced no stdout when redirected"
    );
    assert!(
        stdout.contains("Morph"),
        "status stdout did not mention Morph: {:?}",
        stdout
    );
}

#[test]
fn help_writes_to_redirected_stdout() {
    let output = morph().arg("help").output().expect("failed to run morph");

    assert!(
        output.status.success(),
        "help exited with {:?}",
        output.status.code()
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.trim().is_empty(),
        "help produced no stdout when redirected"
    );
    assert!(
        stdout.contains("USAGE"),
        "help stdout did not contain a usage section: {:?}",
        stdout
    );
}

#[test]
fn unknown_command_reports_on_stderr_with_usage_exit_code() {
    let output = morph()
        .arg("definitely-not-a-command")
        .output()
        .expect("failed to run morph");

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty(), "unexpected stdout on failure");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Unknown command"),
        "missing diagnostic on stderr: {:?}",
        stderr
    );
}

#[test]
fn missing_option_value_is_a_usage_error() {
    let output = morph()
        .args(["convert", "input.pdf", "--to"])
        .output()
        .expect("failed to run morph");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--to"),
        "missing option diagnostic on stderr: {:?}",
        stderr
    );
}
